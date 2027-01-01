//! `reqwest` 기반 **SiteTransport** 구현.
//!
//! 이 모듈은 설정된 사이트 출처(스킴·호스트·포트)를 알고, 메모리 안의
//! **Clearance Session**(쿠키 + WebView2 User-Agent)을 요청에 반영한다. 쿠키는
//! 행을 만들지 않고 직접 `Cookie` 헤더로 만들며, 리다이렉트를 따라갈 때마다
//! 목적지 출처를 다시 비교한다.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::hash::BuildHasher;
use std::io;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard as StdMutexGuard, Once, RwLock, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, COOKIE, LOCATION, REFERER, RETRY_AFTER,
    USER_AGENT,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant as TokioInstant;
use tower_layer::Layer;
use tower_service::Service;
use url::Url;

use crate::error::{EngineError, ErrorCode, TransportError, TransportInitError};
use crate::proxy::{ProxyKind, ProxyResolver, ProxyRoute, ProxySettings, SystemProxySettings};
use crate::request_slots::{FirstRequestTicket, RequestSide, RequestSlotPermit, RequestSlots};
use crate::session::{ClearanceSession, SiteOrigin};
use crate::settings::{DEFAULT_MAX_CONCURRENT_REQUESTS, DEFAULT_MAX_CONCURRENT_SLIDES_PER_JOB};

/// 세션이 없을 때 모든 요청에 쓰는 앱의 User-Agent.
const APP_USER_AGENT: &str = concat!("HentaiPawDownloader/", env!("CARGO_PKG_VERSION"));

/// 문서와 **Slide**에 각각 맞는 `Accept` 헤더. 실제 사이트 스파이크에서 쓴 값이다.
const DOCUMENT_ACCEPT: &str = "text/html";
const SLIDE_ACCEPT: &str = "image/*,*/*;q=0.8";
const ACCEPT_LANGUAGE_VALUE: &str = "ko,en;q=0.8";

/// 응답 헤더를 기다리는 시간이자 본문의 한 번 읽기 사이에 허용하는 시간.
/// 연결 차례·재시도 간격·연결 수립에 쓴 시간은 여기에 들지 않는다.
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 세션 확인 전체에 허용하는 기본 마감 시간.
const DEFAULT_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(90);

/// 응답 실패 뒤 자동 재시도의 첫 대기 시간.
const DEFAULT_RESPONSE_RETRY_INITIAL_DELAY: Duration = Duration::from_secs(1);
/// `Retry-After`가 없거나 읽을 수 없는 `429` 뒤 자동 재시도의 첫 대기 시간.
const DEFAULT_RATE_LIMIT_RETRY_INITIAL_DELAY: Duration = Duration::from_secs(10);
/// 첫 시도 뒤에 더 시도할 수 있는 최대 횟수.
const MAX_RESPONSE_RETRIES: usize = 3;
/// `Network blocked` 보류 중 기다리는 작업이 연결을 다시 확인하는 기본 간격.
const DEFAULT_CONNECTION_PROBE_INTERVAL: Duration = Duration::from_secs(15);
/// 비정상적으로 큰 `Retry-After`도 두 시계와 RFC 3339 직렬화가 감당하도록
/// 대기 시간에 두는 하나의 상한. 정상 범위의 긴 값은 그대로 따른다.
const MAX_RATE_LIMIT_DELAY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// 연결 수립 실패를 다시 시도하는 정책과 세션 확인 마감.
///
/// `budget`은 한 요청에서 새 연결 시도를 시작할 수 있는 시간이다. 실제 사이트
/// 측정값(ADR-0003: 콜드 TLS 핸드셰이크 성공률이 낮고 한 요청이 28초·28회
/// 재시도가 필요했음)을 반영해 기본값을 60초로 두고, 한 번의 연결 시도에
/// 허용하는 `attempt_timeout`은 10초로 둔다. 테스트는 이 값을 줄여서 빠르게
/// 검증한다.
///
/// 재시도 규칙은 "마감 전이면 새 시도를 시작한다"이다. 첫 시도는 즉시 시작하고,
/// 재시도 가능한 연결 수립 실패 뒤에는 `budget`이 아직 지나지 않았으면
/// `interval`만큼 쉰 뒤에도 마감 전일 때 다음 시도를 시작한다. 그래서 마지막
/// 시도는 마감을 넘겨 끝날 수 있고, 실제 종료 시각은 예산을 최대 한 번의
/// `attempt_timeout`까지 넘길 수 있다. 즉 60초는 전체 소요 시간의 상한이 아니라
/// **새 시도를 시작할 수 있는 시간**이며, 마지막 시도는 시도 제한(10초)만큼 더
/// 걸릴 수 있다. 반대로 `interval`을 기다리는 동안 마감이 지나면 새 시도를
/// 시작하지 않는다.
///
/// `verification_timeout`은 세션 확인 전체에 거는 별도의 마감이다(기본 90초).
/// 확인 요청의 연결 재시도·리다이렉트·본문 읽기를 모두 포함하며, 다운로드의
/// 읽기 제한(`read_timeout`)과는 별개다.
///
/// 문서·**Slide** 요청의 응답 실패(응답 시간 초과, `5xx`, `429`)는 첫 시도 뒤에
/// 최대 3번 더 시도한다. 응답 시간 초과와 `5xx`는
/// `response_retry_initial_delay`에서 시작해 두 배씩 늘어나며(기본 1·2·4초),
/// 매번 80~100% 사이의 무작위 값으로 조금씩 달라진다. `429`는
/// `retry_after`가 있으면 그 값, 없거나 읽을 수 없으면
/// `rate_limit_retry_initial_delay`에서 시작해 두 배씩 늘어나며(기본
/// 10·20·40초, 마지막 재시도 뒤에도 40초) 매번 80~100% 사이의 무작위 값으로
/// 달라진다. 앱은 그 응답을 보낸 서버(스킴·호스트·포트)로 대기 시간이 끝날
/// 때까지 새 요청을 보내지 않는다. 세션 확인 요청에는 이 응답 재시도를
/// 적용하지 않는다.
/// 테스트는 첫 지연 값을 줄여 자동 재시도를 빠르게 확인한다.
///
/// `connection_probe_interval`은 `Network blocked` 보류 중 기다리는 작업이
/// 연결을 다시 확인하는 간격이다(기본 15초). 테스트는 이 값도 줄여 확인
/// 요청이 실제로 15초를 기다리지 않게 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// 새 연결 시도를 시작할 수 있는 시간. 마지막 시도는 이 시간을 넘겨 끝날 수 있다.
    pub budget: Duration,
    /// 실패한 시도와 다음 시도 사이의 간격. 0이면 쉬지 않고 바로 다시 시도한다.
    pub interval: Duration,
    /// 한 번의 연결 시도(연결 타임아웃)에 허용하는 시간.
    pub attempt_timeout: Duration,
    /// 세션 확인 전체(연결 재시도·리다이렉트·본문 읽기 포함)에 허용하는 마감. 기본값은 90초.
    pub verification_timeout: Duration,
    /// 응답 실패 뒤 첫 자동 재시도까지 기다리는 시간. 0이면 쉬지 않는다.
    pub response_retry_initial_delay: Duration,
    /// `Retry-After`가 없거나 읽을 수 없는 `429` 뒤 첫 대기 시간.
    /// 기본값은 10초이며, 다음 `429`마다 두 배씩 늘어난다.
    pub rate_limit_retry_initial_delay: Duration,
    /// `Network blocked` 보류 중 연결을 다시 확인하는 간격. 기본값은 15초.
    pub connection_probe_interval: Duration,
}

impl RetryPolicy {
    /// 새 정책을 만든다. `verification_timeout`, 응답 재시도 첫 지연,
    /// 연결 확인 간격은 기본값으로 채운다. 값의 유효성은
    /// [`ReqwestSiteTransport`]를 만들 때 검사한다.
    pub fn new(budget: Duration, interval: Duration, attempt_timeout: Duration) -> Self {
        Self {
            budget,
            interval,
            attempt_timeout,
            verification_timeout: DEFAULT_VERIFICATION_TIMEOUT,
            response_retry_initial_delay: DEFAULT_RESPONSE_RETRY_INITIAL_DELAY,
            rate_limit_retry_initial_delay: DEFAULT_RATE_LIMIT_RETRY_INITIAL_DELAY,
            connection_probe_interval: DEFAULT_CONNECTION_PROBE_INTERVAL,
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            budget: Duration::from_secs(60),
            interval: Duration::from_millis(400),
            attempt_timeout: Duration::from_secs(10),
            verification_timeout: DEFAULT_VERIFICATION_TIMEOUT,
            response_retry_initial_delay: DEFAULT_RESPONSE_RETRY_INITIAL_DELAY,
            rate_limit_retry_initial_delay: DEFAULT_RATE_LIMIT_RETRY_INITIAL_DELAY,
            connection_probe_interval: DEFAULT_CONNECTION_PROBE_INTERVAL,
        }
    }
}

/// Distinguishes site documents from **Slide** downloads at the transport boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Document,
    Slide,
}

/// One fetch through a [`SiteTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRequest {
    pub url: Url,
    pub kind: ResourceKind,
}

impl SiteRequest {
    pub fn document(url: Url) -> Self {
        Self {
            url,
            kind: ResourceKind::Document,
        }
    }

    pub fn slide(url: Url) -> Self {
        Self {
            url,
            kind: ResourceKind::Slide,
        }
    }
}

/// Successful response body and the URL it was finally served from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteResponse {
    pub bytes: Vec<u8>,
    pub final_url: Url,
    /// 이 응답을 준 마지막 요청이 서버로 나간 시각.
    pub sent_at: TokioInstant,
}

/// 한 번의 `fetch` 결과와 그 요청에 실제로 쓴 세션의 세대.
#[derive(Debug)]
pub struct FetchOutcome {
    /// 요청을 시작한 경로 세대. 실제로 보냈으면 그 시도의 세션 세대로 바뀐다.
    /// 보내지 못하고 끝난 요청도 시작한 경로 세대를 실어 경로 전환과 구분한다.
    pub generation: u64,
    pub result: Result<SiteResponse, TransportError>,
}

/// 요청 제한으로 기다리는 요청의 정체성.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RateLimitWaiter {
    /// **Download Job** 하나.
    Job(String),
    /// **Listing** 읽기 하나.
    Listing(String),
    /// 언어 알아보기 요청 하나.
    Resolve(String),
}

/// 요청 제한으로 기다리는 작업·Listing·언어 알아보기 하나와 그 요청들 가운데
/// 가장 늦은 재개 때.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitWaitSnapshot {
    pub waiter: RateLimitWaiter,
    pub resume_at: SystemTime,
}

/// 한 요청이 새 전송을 보내는 동안의 추적 정보.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestTracking {
    pub waiter: Option<RateLimitWaiter>,
    /// 같은 작업·Listing·언어 알아보기의 여러 요청을 구분하는 번호. `waiter`가
    /// 있을 때 쓴다.
    pub waiter_request: u64,
    /// 이 요청이 대기열 보류를 지켜야 하는지. 표지·인증 확인·연결 확인은
    /// 지키지 않는다.
    pub hold_gated: bool,
    /// 이 호출이 받을 `429`가 이 요청에서 몇 번째 응답인지(0부터).
    pub rate_limit_response_index: u32,
    /// 이 호출까지의 전체 응답 자동 재시도 순번(0부터). 짧은 `Retry-After`와
    /// 응답 재시도 간격(기본 1·2·4초) 중 긴 쪽을 고르는 데 쓴다.
    pub response_retry_index: usize,
    /// 인증 확인이 이번 확인에서 요청 제한 대기를 실제로 했는지 기록하는 깃발.
    pub rate_limit_waited: Option<Arc<AtomicBool>>,
    /// 처음 시작하는 작업의 첫 요청이거나 같은 서버로 가는 **Slide**면 그
    /// 차례 표. 자리를 얻기 전에 이 티켓의 차례를 기다리고, 요청이 전송
    /// 단계에 들어가면 차례를 넘긴다.
    pub first_request: Option<Arc<FirstRequestTicket>>,
}

tokio::task_local! {
    static REQUEST_TRACKING: RequestTracking;
}

/// 한 전송 호출 동안 요청 추적 정보를 실어 보낸다.
pub(crate) async fn with_request_tracking<F, T>(tracking: RequestTracking, future: F) -> T
where
    F: Future<Output = T>,
{
    REQUEST_TRACKING.scope(tracking, future).await
}

fn current_request_tracking() -> RequestTracking {
    REQUEST_TRACKING.try_with(Clone::clone).unwrap_or_default()
}

fn request_side_from_tracking(tracking: &RequestTracking) -> RequestSide {
    match &tracking.waiter {
        Some(RateLimitWaiter::Job(job_id)) => RequestSide::Job(job_id.clone()),
        Some(RateLimitWaiter::Listing(request_id)) => RequestSide::Listing(request_id.clone()),
        Some(RateLimitWaiter::Resolve(_)) => RequestSide::Resolve,
        None => RequestSide::Check,
    }
}

/// 한 번의 전송 호출에서 함께 쓰는 호스트 연결 조정자, 요청 추적, 자리 문맥.
struct SendState<'a> {
    connections: &'a ConnectionCoordinator,
    tracking: &'a RequestTracking,
    side: &'a RequestSide,
    slot: &'a mut Option<RequestSlotPermit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GateDeadline {
    instant: Instant,
    resume_at: SystemTime,
}

/// 요청을 보내지 못하게 막는 게이트 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateBlock {
    Hold,
    RateLimited(GateDeadline),
}

#[derive(Default)]
struct RateLimitGateState {
    /// 지금 유효한 네트워크 경로 세대. 이전 세대가 늦게 기록하는 `429` 마감은
    /// 무시하고, 경로가 바뀔 때 서버별 마감만 지운다.
    route_generation: u64,
    /// 서버(스킴·호스트·포트)마다 다시 요청을 보낼 수 있는 때.
    deadlines: HashMap<String, GateDeadline>,
    /// 지금 요청을 보내지 못하고 기다리는 작업·Listing·언어 알아보기마다,
    /// 요청을 구분하는 번호별로 그 요청이 갈 서버. 재개 시각은 여기 저장하지
    /// 않고 `waits()`가 그 시점의 `deadlines`에서 가장 늦은 것을 읽는다.
    waiters: HashMap<RateLimitWaiter, HashMap<u64, String>>,
    next_serial: u64,
}

/// 모든 요청이 함께 쓰는 서버별 `429` 대기 상태와 표시할 대기 목록.
///
/// 잠금은 상태를 읽고 쓰는 동안만 잡으며, 어떤 비동기 대기도 잠금을 쥔 채 하지
/// 않는다. 상태가 바뀔 때마다 `changed`에 새 번호를 보내 기다리는 요청과
/// 스냅샷 발행기가 깨어난다.
struct RateLimitGate {
    state: StdMutex<RateLimitGateState>,
    changed: watch::Sender<u64>,
    /// 엔진이 연결한 대기열 보류 신호. `None`이면 보류를 지키지 않는다.
    hold: StdMutex<Option<watch::Receiver<bool>>>,
}

impl RateLimitGate {
    fn new() -> Arc<Self> {
        let (changed, _) = watch::channel(0);
        Arc::new(Self {
            state: StdMutex::new(RateLimitGateState::default()),
            changed,
            hold: StdMutex::new(None),
        })
    }

    fn lock_state(&self) -> StdMutexGuard<'_, RateLimitGateState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn notify_locked(&self, state: &mut RateLimitGateState) {
        state.next_serial = state.next_serial.wrapping_add(1);
        self.changed.send_replace(state.next_serial);
    }

    fn notify(&self) {
        let mut state = self.lock_state();
        self.notify_locked(&mut state);
    }

    fn set_hold(&self, hold: watch::Receiver<bool>) {
        *self
            .hold
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hold);
        self.notify();
    }

    fn hold_receiver(&self) -> Option<watch::Receiver<bool>> {
        self.hold
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn hold_is_set(&self) -> bool {
        self.hold
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(|receiver| *receiver.borrow())
    }

    fn deadline_for(&self, origin: &str) -> Option<GateDeadline> {
        self.lock_state().deadlines.get(origin).copied()
    }

    /// 경로가 바뀌면 서버별 `429` 마감만 지우고 보류 신호·대기 표시·구독은
    /// 그대로 둔다. 이후 이전 경로 세대가 기록하는 마감은 무시한다.
    fn clear_deadlines(&self, route_generation: u64) {
        let mut state = self.lock_state();
        state.route_generation = route_generation;
        if !state.deadlines.is_empty() {
            state.deadlines.clear();
        }
        self.notify_locked(&mut state);
    }

    /// 이 서버의 대기 시각을 `delay` 뒤로 미룬다. 이미 더 늦은 대기가 있으면
    /// 줄이지 않고 그대로 둔다. 너무 큰 값은 여기서 한 번만 제한한다.
    fn extend_deadline(&self, origin: String, delay: Duration, route_generation: u64) {
        let delay = delay.min(MAX_RATE_LIMIT_DELAY);
        if delay.is_zero() {
            return;
        }
        let now_system = SystemTime::now();
        let now_instant = Instant::now();
        let instant = now_instant + delay;
        let resume_at = now_system + delay;
        let mut state = self.lock_state();
        if state.route_generation != route_generation {
            return;
        }
        let should_update = state
            .deadlines
            .get(&origin)
            .is_none_or(|current| current.instant < instant);
        if should_update {
            state
                .deadlines
                .insert(origin, GateDeadline { instant, resume_at });
            self.notify_locked(&mut state);
        }
    }

    /// 이 작업·Listing·언어 알아보기의 요청 `request`가 아직 나가지 못했고 갈
    /// 서버가 `origin`임을 기록한다. 같은 요청이 다른 서버로 바뀌면 출처를
    /// 갱신하고, `None`이면 그 요청의 등록만 지운다.
    fn set_waiter_origin(&self, waiter: &RateLimitWaiter, request: u64, origin: Option<String>) {
        let mut state = self.lock_state();
        let changed = match origin {
            Some(origin) => {
                let requests = state.waiters.entry(waiter.clone()).or_default();
                if requests.get(&request) == Some(&origin) {
                    false
                } else {
                    requests.insert(request, origin);
                    true
                }
            }
            None => {
                let Some(requests) = state.waiters.get_mut(waiter) else {
                    return;
                };
                let removed = requests.remove(&request).is_some();
                let empty = requests.is_empty();
                if empty {
                    state.waiters.remove(waiter);
                }
                removed
            }
        };
        if changed {
            self.notify_locked(&mut state);
        }
    }

    fn waits(&self) -> Vec<RateLimitWaitSnapshot> {
        let now = Instant::now();
        let state = self.lock_state();
        state
            .waiters
            .iter()
            .filter_map(|(waiter, requests)| {
                let deadline = requests
                    .values()
                    .filter_map(|origin| state.deadlines.get(origin))
                    .filter(|deadline| deadline.instant > now)
                    .max_by_key(|deadline| deadline.resume_at)?;
                Some(RateLimitWaitSnapshot {
                    waiter: waiter.clone(),
                    resume_at: deadline.resume_at,
                })
            })
            .collect()
    }
}

/// 대기하던 요청이 중간에 사라지면(취소·종료) 표시 목록에서도 즉시 지운다.
struct WaiterRegistration<'a> {
    gate: &'a RateLimitGate,
    waiter: Option<RateLimitWaiter>,
    request: u64,
}

impl Drop for WaiterRegistration<'_> {
    fn drop(&mut self) {
        if let Some(waiter) = &self.waiter {
            self.gate.set_waiter_origin(waiter, self.request, None);
        }
    }
}

/// Port for fetching documents and **Slides**.
///
/// The engine never assumes that a **Slide** shares the configured site origin:
/// every **Slide** is fetched from the absolute URL found in the **Slide Sequence**.
#[async_trait]
pub trait SiteTransport: Send + Sync {
    /// 요청 하나를 한 번 보낸다. 리다이렉트와 연결 수립 재시도는 안에서 처리하고,
    /// 응답 실패 자동 재시도는 하지 않는다. 결과와 함께 그 요청에 실제로 쓴
    /// 세션의 세대를 돌려준다.
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome;

    /// [`Self::fetch`]와 같지만 응답 본문을 읽는 동안 받은 바이트 수를
    /// `on_body_bytes`로 알린다. 각 호출은 그 요청에서 마지막으로 이어서 받은
    /// 바이트 수다.
    ///
    /// 기본 구현은 진행률을 알리지 않는다. 문서 요청에는 쓰지 않고 **Slide**
    /// 본문에만 쓴다.
    async fn fetch_with_progress(
        &self,
        request: SiteRequest,
        on_body_bytes: &(dyn Fn(u64) + Send + Sync),
    ) -> FetchOutcome {
        let _ = on_body_bytes;
        self.fetch(request).await
    }

    /// 표지 요청 하나를 `max_body_bytes` 이내로 받는다.
    ///
    /// 기본 구현은 [`Self::fetch`]에 위임한다. 운영 전송은 본문을 받는 도중
    /// 크기 제한을 적용하고, 같은 호스트의 다운로드 요청과 연결 차례·재시도
    /// 예산을 공유하지 않는다. 표지 요청은 세션 확인이나 대기열 보류로 이어지지
    /// 않는다. 요청을 보내지 않고 기다려야 하는 서버의 `429` 대기를 만나면
    /// 기다리지 않고 [`TransportError::RateLimitUnsent`]로 바로 거부한다.
    /// 요청을 보낸 뒤 응답으로 받은 `429`는 [`TransportError::RateLimited`]다.
    async fn fetch_cover(&self, request: SiteRequest, max_body_bytes: usize) -> FetchOutcome {
        let _ = max_body_bytes;
        self.fetch(request).await
    }

    /// 응답 실패 뒤 다음 시도까지 기다릴 시간. `retry_index`는 0부터 시작하는
    /// 재시도 순번이고, 정책상 더 시도하지 않으면 `None`이다. `429`는 실제
    /// 대기를 전송 계층이 관리하므로 재시도할 수 있으면 `Duration::ZERO`다.
    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration>;

    /// 현재 **Clearance Session**의 세대 번호. 세션이 설치될 때마다 1씩 커지고
    /// 경로가 바뀔 때도 1씩 커진다. 경로가 시작된 세대는
    /// [`Self::generation_status`]로 함께 읽는다.
    fn session_generation(&self) -> u64;

    /// 요청 세대와 현재 경로가 시작된 세대, 세션 존재 여부를 한 번에 읽는다.
    /// 기본 구현은 세션 세대만 아는 시험용 전송을 위한 것이다.
    fn generation_status(&self) -> TransportGeneration {
        let generation = self.session_generation();
        TransportGeneration {
            generation,
            route_start_generation: 0,
            has_session: generation > 0,
        }
    }

    /// 저장하기 전에 새 프록시 경로를 준비한다. 클라이언트 생성처럼 실패할 수
    /// 있는 작업을 여기서 끝내고, 성공하면 [`Self::apply_proxy_route`]가 그
    /// 준비를 적용한다. 기본 구현은 프록시를 바꾸지 않는 전송이다.
    fn prepare_proxy_route(
        &self,
        _settings: &ProxySettings,
        _system: &SystemProxySettings,
    ) -> Result<(), EngineError> {
        Ok(())
    }

    /// 준비한 프록시 경로를 적용한다. 실제 경로 규칙이 바뀌었으면 새 경로 세대를
    /// 돌려주고, 바뀌지 않았으면 `None`을 돌려준다.
    fn apply_proxy_route(&self) -> Option<u64> {
        None
    }

    /// 세션 세대가 바뀔 때마다 새 값을 받는 구독을 만든다.
    /// 지금 값은 반환된 수신자의 `borrow()`로 읽는다.
    fn session_changes(&self) -> watch::Receiver<u64>;

    /// `Network blocked` 보류 중 연결을 다시 확인하는 간격.
    fn connection_probe_interval(&self) -> Duration;

    /// 대기열 보류가 있는 동안 새 요청을 보내지 않도록 보류 신호를 연결한다.
    /// 기본 구현은 보류 신호를 쓰지 않는다.
    fn set_hold_gate(&self, _hold: watch::Receiver<bool>) {}

    /// 앱 전체 동시 요청 수와 한 작업의 동시 **Slide** 수 한도를 함께 바꾼다.
    /// 올리면 자리를 기다리던 요청이 바로 나가고, 내려도 이미 보낸 요청은
    /// 그대로 둔다. 기본 구현은 한도를 두지 않는다.
    fn set_request_limits(&self, _max_requests: u32, _max_slides_per_job: u32) {}

    /// 요청 제한 대기 상태가 바뀔 때마다 새 값을 받는 구독. 대기 상태를
    /// 제공하지 않는 전송은 `None`이다.
    fn rate_limit_changes(&self) -> Option<watch::Receiver<u64>> {
        None
    }

    /// 지금 요청 제한으로 기다리는 작업·Listing·언어 알아보기. 기본 구현은 빈
    /// 목록이다.
    fn rate_limit_waits(&self) -> Vec<RateLimitWaitSnapshot> {
        Vec::new()
    }

    /// 아직 보내지 못한 작업·Listing·언어 알아보기 요청의 대기 표시를 그 요청이
    /// 갈 서버의 주소 `url`과 함께 등록한다. `request`는 같은 작업·Listing·언어
    /// 알아보기의 여러 요청을 구분하는 번호이고, 같은 요청이 다시 등록하면 서버만
    /// 갱신한다. 기본 구현은 대기 상태를 제공하지 않는 전송이므로 아무것도 하지
    /// 않는다.
    fn register_rate_limit_waiter(&self, _waiter: &RateLimitWaiter, _request: u64, _url: &Url) {}

    /// 그 작업·Listing·언어 알아보기 요청 하나가 더 이상 보내지 못하고 기다리지
    /// 않음을 표시한다. 같은 작업·Listing·언어 알아보기의 다른 요청의 대기는
    /// 그대로 둔다. 기본 구현은 아무것도 하지 않는다.
    fn unregister_rate_limit_waiter(&self, _waiter: &RateLimitWaiter, _request: u64) {}

    /// `Network blocked` 보류 중 연결 확인 요청을 한 번 보낸다.
    ///
    /// 연결 수립 예산을 쓰지 않고 한 번만 시도한다. 응답을 받았으면(상태나
    /// 내용과 관계없이) `true`, 연결을 맺지 못했으면 `false`다.
    async fn probe(&self, request: SiteRequest) -> bool;
}

/// 한 시점의 요청 세대. `generation`은 세션 설치와 경로 전환 때 모두 커지고,
/// `route_start_generation`은 현재 경로가 시작된 때의 `generation`이다. 따라서
/// 요청 세대가 `route_start_generation`보다 작으면 경로가 바뀐 것이고, 같거나
/// 크면서 현재 세대보다 작으면 같은 경로에서 세션만 바뀐 것이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransportGeneration {
    pub generation: u64,
    pub route_start_generation: u64,
    pub has_session: bool,
}

/// 한 경로 세대가 소유하는 클라이언트와 연결 조정자. 경로가 바뀌면 통째로
/// 새것으로 바뀌고 이전 세대는 참조가 사라질 때 버려진다.
struct NetworkGeneration {
    resolver: ProxyResolver,
    client: reqwest::Client,
    /// SOCKS4 목적지 이름을 IPv4로만 푸는 전용 클라이언트. SOCKS4를 고를 수
    /// 있는 경로에서만 만든다. 직접·HTTP·SOCKS5 경로는 기본 해석기를 쓴다.
    socks4_client: Option<reqwest::Client>,
    /// 호스트마다 하나씩 두는 연결 수립 조정자.
    connections: ConnectionCoordinator,
    /// 표지 전용 연결 수립 조정자. Slide와 같은 호스트라도 연결 차례와 재시도
    /// 예산을 다운로드와 나누지 않는다.
    cover_connections: ConnectionCoordinator,
}

impl NetworkGeneration {
    fn client_for_route(&self, route: &ProxyRoute) -> &reqwest::Client {
        if matches!(
            route,
            ProxyRoute::Proxy(endpoint) if endpoint.kind == ProxyKind::Socks4
        ) {
            self.socks4_client.as_ref().unwrap_or(&self.client)
        } else {
            &self.client
        }
    }
}

type Socks4Lookup = Arc<dyn Fn(&str) -> io::Result<Vec<SocketAddr>> + Send + Sync>;

#[derive(Clone)]
enum Socks4ResolverSource {
    System,
    Custom(Socks4Lookup),
}

/// SOCKS4 목적지 이름을 IPv4로만 고르는 해석기.
///
/// 프록시 주소 자체의 이름은 시스템 해석 결과를 그대로 두고, 목적지 이름만
/// IPv4로 거른다. IPv4가 없으면 빈 목록이나 SOCKS4a로 넘기지 않고 오류로
/// 끝낸다.
#[derive(Clone)]
struct Socks4DnsResolver {
    proxy_hosts: Arc<HashSet<String>>,
    source: Socks4ResolverSource,
}

impl reqwest::dns::Resolve for Socks4DnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let proxy_hosts = Arc::clone(&self.proxy_hosts);
        let source = self.source.clone();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = match source {
                Socks4ResolverSource::System => tokio::net::lookup_host((host.as_str(), 0))
                    .await
                    .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)?
                    .collect(),
                Socks4ResolverSource::Custom(lookup) => lookup(&host)
                    .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)?,
            };
            let preserve_all = proxy_hosts.contains(&host.to_ascii_lowercase());
            let selected: Vec<SocketAddr> = if preserve_all {
                addrs
            } else {
                addrs.into_iter().filter(SocketAddr::is_ipv4).collect()
            };
            if selected.is_empty() && !preserve_all {
                return Err(Box::new(io::Error::new(
                    ErrorKind::NotFound,
                    "no IPv4 address for the SOCKS4 destination",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(selected.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

struct TransportState {
    generation: u64,
    route_start_generation: u64,
    network: Arc<NetworkGeneration>,
    session: Option<ClearanceSession>,
}

struct RouteSnapshot {
    network: Arc<NetworkGeneration>,
    route_generation: u64,
}

enum PreparedProxy {
    Unchanged,
    Replace(Arc<NetworkGeneration>),
}

static INSTALL_RUSTLS_PROVIDER: Once = Once::new();

fn ensure_rustls_provider() {
    INSTALL_RUSTLS_PROVIDER.call_once(|| {
        // reqwest is built with `rustls-no-provider`, so the process picks the
        // crypto provider explicitly. `ring` avoids a NASM dependency on Windows.
        // rustls 0.23.48+ deprecates this ring constructor only because it lacks
        // post-quantum algorithms; ring is still the chosen provider for this app.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// 확인을 통과한 **Clearance Session**.
///
/// [`ReqwestSiteTransport::verify_session`]이 확인을 통과시킨 값만 이 타입으로
/// 만들어지며, 밖에서 만들 수 있는 공개 생성자나 필드는 없다. 확인한 사이트
/// 출처를 함께 가지므로 다른 출처의 전송에는 설치할 수 없다.
/// [`ReqwestSiteTransport::install_session`]에 넘겨야 다운로드용 세션으로
/// 설치된다. 쿠키 이름과 값은 [`fmt::Debug`]에 나오지 않는다.
pub struct VerifiedSession {
    session: ClearanceSession,
    /// 이 세션을 확인한 사이트 출처. 다른 출처의 전송에는 설치할 수 없다.
    origin: SiteOrigin,
    /// 이 세션을 확인한 경로 세대. 경로가 바뀌면 설치하지 않는다.
    route_generation: u64,
}

/// 리다이렉트를 따라갈 범위.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirectScope {
    /// 다운로드 요청: 다른 출처로 가는 리다이렉트도 따라간다. 쿠키는 목적지
    /// 출처가 설정된 사이트와 같을 때만 붙는다.
    Any,
    /// 세션 확인: 사이트 출처 밖으로 가는 리다이렉트는 요청하지 않고 실패한다.
    SiteOriginOnly,
}

impl fmt::Debug for VerifiedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("VerifiedSession")
            .field(&self.session)
            .finish()
    }
}

fn proxy_url_for_route(route: &ProxyRoute) -> Option<Url> {
    let ProxyRoute::Proxy(endpoint) = route else {
        return None;
    };
    let scheme = match endpoint.kind {
        ProxyKind::Http => "http",
        ProxyKind::Socks4 => "socks4",
        ProxyKind::Socks5 => "socks5h",
    };
    Some(
        Url::parse(&format!("{scheme}://{}:{}", endpoint.host, endpoint.port))
            .expect("a validated proxy endpoint always forms a URL"),
    )
}

fn build_network_generation(
    loopback_only: bool,
    resolver: ProxyResolver,
    extra_roots: &[reqwest::Certificate],
    socks4_lookup: Option<Socks4Lookup>,
) -> Result<NetworkGeneration, TransportInitError> {
    let base_builder = || {
        let mut builder = reqwest::Client::builder()
            .user_agent(APP_USER_AGENT)
            // 응답 제한은 헤더 마감과 본문 읽기에서 따로 건다. 클라이언트의
            // `read_timeout`은 `send()`부터 재서 연결 차례·수립 시간까지 포함한다.
            // 리다이렉트는 직접 따라가며 홉마다 출처를 다시 검사한다.
            .redirect(reqwest::redirect::Policy::none())
            // 연결 제한과 차례는 커넥터 층 안에서만 건다. 클라이언트의
            // `connect_timeout`은 차례를 기다리는 시간까지 재므로 쓰지 않는다.
            .connector_layer(ConnectionTurnLayer);
        for certificate in extra_roots {
            builder = builder.add_root_certificate(certificate.clone());
        }
        builder
    };
    let mut builder = base_builder();
    if loopback_only {
        // Loopback fixtures are local; inherited environment/system proxies
        // must never divert them.
        builder = builder.no_proxy();
    } else {
        // 명시적인 사용자 정의 프록시 하나만 두면 reqwest의 자동 시스템·환경
        // 프록시가 꺼진다. URL마다 현재 세대의 해석기가 경로를 고른다.
        let resolver_for_proxy = resolver.clone();
        builder = builder.proxy(reqwest::Proxy::custom(move |url| {
            proxy_url_for_route(&resolver_for_proxy.route_for(url))
        }));
    }
    let client = builder
        .build()
        .map_err(|error| TransportInitError(error.without_url().to_string()))?;
    let socks4_client = if !loopback_only && resolver.uses_socks4() {
        let resolver_for_proxy = resolver.clone();
        let proxy_hosts: HashSet<String> = resolver
            .proxy_hosts()
            .into_iter()
            .map(|host| host.to_ascii_lowercase())
            .collect();
        let source = match socks4_lookup {
            Some(lookup) => Socks4ResolverSource::Custom(lookup),
            None => Socks4ResolverSource::System,
        };
        let socks4_builder = base_builder()
            .dns_resolver(Socks4DnsResolver {
                proxy_hosts: Arc::new(proxy_hosts),
                source,
            })
            .proxy(reqwest::Proxy::custom(
                move |url| match resolver_for_proxy.route_for(url) {
                    ProxyRoute::Proxy(endpoint) if endpoint.kind == ProxyKind::Socks4 => {
                        proxy_url_for_route(&ProxyRoute::Proxy(endpoint))
                    }
                    _ => None,
                },
            ));
        Some(
            socks4_builder
                .build()
                .map_err(|error| TransportInitError(error.without_url().to_string()))?,
        )
    } else {
        None
    };
    Ok(NetworkGeneration {
        resolver,
        client,
        socks4_client,
        connections: ConnectionCoordinator::default(),
        cover_connections: ConnectionCoordinator::default(),
    })
}

/// `reqwest`와 `rustls`(`ring`)를 쓰는 운영용 [`SiteTransport`].
///
/// 확인을 통과한 [`ClearanceSession`]을 메모리에만 두고 쿠키 항아리는 쓰지
/// 않는다. 요청마다 자기 URL과 모든 리다이렉트 홉의 URL이 설정된 사이트
/// 출처와 같은지 새로 판단한 뒤에만 `Cookie`를 붙인다. 세션은
/// [`Self::verify_session`]으로 확인을 통과한 값만 [`Self::install_session`]으로
/// 설치할 수 있다.
pub struct ReqwestSiteTransport {
    site_origin: SiteOrigin,
    loopback_only: bool,
    retry: RetryPolicy,
    read_timeout: Duration,
    /// 시험에서 로컬 HTTPS 서버를 신뢰시키기 위한 추가 루트. 경로를 바꿔
    /// 클라이언트를 다시 만들 때도 유지한다.
    extra_roots: Vec<reqwest::Certificate>,
    /// 현재 경로 세대·세션·클라이언트를 함께 읽고 바꾸는 잠금.
    state: RwLock<TransportState>,
    /// 요청 future의 poll과 경로 적용을 직렬화하는 입장 잠금. 경로 적용은
    /// 배타 구간에서 상태를 바꾸고, 요청은 poll할 때마다 공유 구간 안에서
    /// 경로 세대를 확인한 뒤 안쪽 future를 poll한다. await이나 응답 대기
    /// 동안에는 쥐지 않는다.
    route_gate: RwLock<()>,
    /// 세션 설치와 경로 전환 때마다 새 값을 보낸다.
    session_changes: watch::Sender<u64>,
    /// 경로가 바뀔 때마다 새 경로 세대를 보낸다.
    proxy_changes: watch::Sender<u64>,
    /// DB에 저장하기 전에 만들어 둔 경로. 엔진의 경로 적용 잠금 안에서만 쓴다.
    prepared_proxy: StdMutex<Option<PreparedProxy>>,
    /// 시험에서 SOCKS4 목적지 이름 풀이 순서를 정하기 위한 대체 해석기.
    socks4_dns: StdMutex<Option<Socks4Lookup>>,
    /// 모든 요청이 함께 쓰는 서버별 `429` 대기 상태와 대기 표시 목록.
    rate_limit_gate: Arc<RateLimitGate>,
    /// 앱 전체 동시 요청 자리와 표지 상한.
    request_slots: Arc<RequestSlots>,
}

impl ReqwestSiteTransport {
    /// 설정된 사이트 출처를 아는 기본 전송을 만든다.
    ///
    /// 문서와 **Slide** 요청에 30초 읽기 제한과 기본 [`RetryPolicy`]를 쓴다.
    pub fn new(site_origin: SiteOrigin) -> Result<Self, TransportInitError> {
        Self::build(
            site_origin,
            false,
            DEFAULT_READ_TIMEOUT,
            RetryPolicy::default(),
            Vec::new(),
        )
    }

    /// `HENTAIPAW_SITE_BASE_URL` override가 활성일 때 쓰는 loopback 전용 전송을
    /// 만든다. 클라이언트는 모든 프록시(환경·시스템·명시 설정)를 무시하고, 모든
    /// 요청과 리다이렉트 홉을 loopback 조건으로 검사한다.
    pub fn loopback_only(site_origin: SiteOrigin) -> Result<Self, TransportInitError> {
        Self::build(
            site_origin,
            true,
            DEFAULT_READ_TIMEOUT,
            RetryPolicy::default(),
            Vec::new(),
        )
    }

    /// 읽기 제한과 연결 재시도 정책을 명시해 전송을 만든다.
    ///
    /// 테스트는 짧은 `read_timeout`과 작은 `retry` 예산으로 실제 대기 시간을
    /// 줄인다. 기본값이면 [`Self::new`]를 쓴다.
    pub fn with_policy(
        site_origin: SiteOrigin,
        read_timeout: Duration,
        retry: RetryPolicy,
    ) -> Result<Self, TransportInitError> {
        Self::build(site_origin, false, read_timeout, retry, Vec::new())
    }

    /// 테스트에서 로컬 HTTPS 서버를 신뢰시키기 위한 사설 생성자다. 프로덕션
    /// 경로는 추가 루트 없이 플랫폼 검증기를 쓴다.
    #[cfg(test)]
    fn with_policy_and_extra_roots(
        site_origin: SiteOrigin,
        read_timeout: Duration,
        retry: RetryPolicy,
        extra_roots: Vec<reqwest::Certificate>,
    ) -> Result<Self, TransportInitError> {
        Self::build(site_origin, false, read_timeout, retry, extra_roots)
    }

    fn build(
        site_origin: SiteOrigin,
        loopback_only: bool,
        read_timeout: Duration,
        retry: RetryPolicy,
        extra_roots: Vec<reqwest::Certificate>,
    ) -> Result<Self, TransportInitError> {
        ensure_rustls_provider();
        if retry.budget.is_zero() {
            return Err(TransportInitError(
                "the connection retry budget must be greater than zero".to_string(),
            ));
        }
        if retry.attempt_timeout.is_zero() {
            return Err(TransportInitError(
                "the connection attempt timeout must be greater than zero".to_string(),
            ));
        }
        if retry.verification_timeout.is_zero() {
            return Err(TransportInitError(
                "the verification timeout must be greater than zero".to_string(),
            ));
        }
        if retry.connection_probe_interval.is_zero() {
            return Err(TransportInitError(
                "the connection probe interval must be greater than zero".to_string(),
            ));
        }
        let deadline_now = Instant::now();
        for (field, value) in [
            ("budget", retry.budget),
            ("interval", retry.interval),
            ("attempt_timeout", retry.attempt_timeout),
            ("verification_timeout", retry.verification_timeout),
            (
                "response_retry_initial_delay",
                retry.response_retry_initial_delay,
            ),
            (
                "rate_limit_retry_initial_delay",
                retry.rate_limit_retry_initial_delay,
            ),
            ("connection_probe_interval", retry.connection_probe_interval),
        ] {
            if deadline_now.checked_add(value).is_none() {
                return Err(TransportInitError(format!(
                    "the retry policy {field} is too large to represent as a deadline"
                )));
            }
        }
        let resolver =
            ProxyResolver::new(&ProxySettings::default(), &SystemProxySettings::default())
                .expect("default proxy settings are valid");
        let network = build_network_generation(loopback_only, resolver, &extra_roots, None)?;
        let (session_changes, _) = watch::channel(0);
        let (proxy_changes, _) = watch::channel(0);
        Ok(Self {
            site_origin,
            loopback_only,
            retry,
            read_timeout,
            extra_roots,
            state: RwLock::new(TransportState {
                generation: 0,
                route_start_generation: 0,
                network: Arc::new(network),
                session: None,
            }),
            route_gate: RwLock::new(()),
            session_changes,
            proxy_changes,
            prepared_proxy: StdMutex::new(None),
            socks4_dns: StdMutex::new(None),
            rate_limit_gate: RateLimitGate::new(),
            request_slots: RequestSlots::new(
                DEFAULT_MAX_CONCURRENT_REQUESTS as usize,
                DEFAULT_MAX_CONCURRENT_SLIDES_PER_JOB as usize,
            ),
        })
    }

    /// 현재 요청에 쓸 경로 스냅샷과 그 경로 세대를 읽는다.
    fn route_snapshot(&self) -> RouteSnapshot {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        RouteSnapshot {
            network: Arc::clone(&state.network),
            route_generation: state.route_start_generation,
        }
    }

    /// 이 경로 세대가 아직 현재일 때만 세션과 요청 세대를 읽는다.
    fn session_for_route(
        &self,
        route_generation: u64,
    ) -> Result<(Option<ClearanceSession>, u64), TransportError> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.route_start_generation != route_generation {
            return Err(TransportError::NetworkChanged);
        }
        Ok((state.session.clone(), state.generation))
    }

    /// 현재 경로가 시작된 세대.
    pub fn route_generation(&self) -> u64 {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .route_start_generation
    }

    /// 이 URL에 적용하는 현재 프록시 경로와 그 경로 세대를 한 번에 읽는다.
    /// 셸은 창 인자, 프로필 폴더, 세션 확인의 기대 세대를 같은 스냅샷에서 고른다.
    pub fn proxy_route_with_generation(&self, url: &Url) -> (ProxyRoute, u64) {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            state.network.resolver.route_for(url),
            state.route_start_generation,
        )
    }

    /// 경로가 바뀔 때마다 새 경로 세대를 받는 구독.
    pub fn proxy_changes(&self) -> watch::Receiver<u64> {
        self.proxy_changes.subscribe()
    }

    /// SOCKS4 목적지 이름의 로컬 해석 결과를 시험에서 정한다. 기본은 시스템
    /// 해석기이며, 이 값은 다음 경로 준비부터 적용된다.
    #[doc(hidden)]
    pub fn set_socks4_dns_lookup<F>(&self, lookup: F)
    where
        F: Fn(&str) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static,
    {
        *self
            .socks4_dns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(lookup));
    }

    async fn run_on_route<T, F>(
        &self,
        route_generation: u64,
        future: F,
    ) -> Result<T, TransportError>
    where
        F: Future<Output = Result<T, TransportError>>,
    {
        let mut changes = self.proxy_changes.subscribe();
        let _ = *changes.borrow_and_update();
        if *changes.borrow() != route_generation {
            return Err(TransportError::NetworkChanged);
        }
        let mut route_change = Box::pin(wait_for_route_change(&mut changes, route_generation));
        let mut future = Box::pin(future);
        std::future::poll_fn(|cx| {
            let _guard = self
                .route_gate
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if route_change.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(TransportError::NetworkChanged));
            }
            future.as_mut().poll(cx)
        })
        .await
    }

    /// 후보 세션으로 `verify_url`에 실제 다운로드용 연결로 요청해 확인한다.
    ///
    /// 쿠키가 없거나 User-Agent가 비어 있거나 `verify_url`이 설정된 사이트
    /// 출처 밖이면 요청을 보내지 않고 거부한다. 확인은 연결 재시도·사이트 안
    /// 리다이렉트·본문 읽기를 포함해 [`RetryPolicy::verification_timeout`] 안에
    /// 끝나야 한다. 이 확인이 요청 제한 대기를 실제로 했고 그 때문에 마감을
    /// 넘기면 `RateLimited`로 알리며, 다른 요청이 같은 서버에 걸어 둔 대기만
    /// 있거나 그 밖의 이유로 마감을 넘기면 `RequestFailed`로 실패한다. 사이트
    /// 출처 밖으로 가는 리다이렉트는 그 주소에 요청하지 않고
    /// `UnexpectedContent`로 실패한다. 통과하면 확인한 출처를 함께 가진
    /// [`VerifiedSession`]을 돌려준다.
    ///
    /// 통과해도 세션을 설치하지 않는다. 호출자가 상태를 확인한 뒤
    /// [`Self::install_session`]으로 설치한다. 실패하면 오류만 돌려주며 메모리의
    /// **이전 세션은 바꾸지 않는다**. 오류 문자열에 쿠키 이름·값은 넣지 않는다.
    pub async fn verify_session(
        &self,
        session: ClearanceSession,
        verify_url: &Url,
    ) -> Result<VerifiedSession, TransportError> {
        let route_generation = self.route_generation();
        self.verify_session_at(session, verify_url, route_generation)
            .await
    }

    /// 지정한 경로 세대에서만 통과하는 세션 확인. 인증을 시작했을 때의 경로
    /// 세대를 넘기면 그 뒤 경로가 바뀌었을 때 확인이 통과하지 않는다.
    pub async fn verify_session_at(
        &self,
        session: ClearanceSession,
        verify_url: &Url,
        expected_route_generation: u64,
    ) -> Result<VerifiedSession, TransportError> {
        if !session.has_cookies() {
            return Err(TransportError::UnexpectedContent(
                "the clearance session has no cookies to verify".to_string(),
            ));
        }
        if session.user_agent().trim().is_empty() {
            return Err(TransportError::UnexpectedContent(
                "the clearance session has no WebView2 User-Agent".to_string(),
            ));
        }
        if !self.site_origin.matches(verify_url) {
            return Err(TransportError::UnexpectedContent(
                "the clearance verification URL is outside the configured site origin".to_string(),
            ));
        }
        let route = self.route_snapshot();
        if route.route_generation != expected_route_generation {
            return Err(TransportError::NetworkChanged);
        }
        let request = SiteRequest::document(verify_url.clone());
        let waited_for_rate_limit = Arc::new(AtomicBool::new(false));
        let verification = self.run_on_route(route.route_generation, async {
            let tracking = RequestTracking {
                rate_limit_waited: Some(Arc::clone(&waited_for_rate_limit)),
                ..RequestTracking::default()
            };
            with_request_tracking(tracking, async {
                let mut generation = route.route_generation;
                self.fetch_with_session(
                    &route,
                    &request,
                    SessionSource::Fixed(&session),
                    RedirectScope::SiteOriginOnly,
                    BodyOptions {
                        on_body_bytes: None,
                        max_body_bytes: None,
                    },
                    &mut generation,
                )
                .await?;
                Ok(VerifiedSession {
                    session,
                    origin: self.site_origin.clone(),
                    route_generation: route.route_generation,
                })
            })
            .await
        });
        match tokio::time::timeout(self.retry.verification_timeout, verification).await {
            Ok(result) => result,
            Err(_) => {
                // 이 확인이 요청 제한을 실제로 기다렸을 때만 시간 초과가 아니라
                // 요청 제한 오류로 알리고 남은 대기 시간을 싣는다.
                if waited_for_rate_limit.load(Ordering::SeqCst) {
                    let remaining = self
                        .rate_limit_gate
                        .deadline_for(&origin_key(verify_url))
                        .and_then(|deadline| {
                            let now = Instant::now();
                            (deadline.instant > now).then(|| deadline.instant - now)
                        });
                    let retry_after = remaining.map(|delay| {
                        let seconds = delay.as_secs() + u64::from(delay.subsec_nanos() > 0);
                        Duration::from_secs(seconds.max(1))
                    });
                    return Err(TransportError::RateLimited { retry_after });
                }
                Err(TransportError::RequestFailed(format!(
                    "timed out while verifying the clearance session after {:?}",
                    self.retry.verification_timeout
                )))
            }
        }
    }

    /// 확인을 통과한 세션을 다운로드용 메모리 세션으로 설치한다.
    ///
    /// [`VerifiedSession`]은 [`Self::verify_session`]이 통과시킨 값만 만들 수
    /// 있으므로 확인되지 않은 세션은 설치할 수 없다. 확인한 출처가 이 전송의
    /// 사이트 출처와 다르면 설치하지 않고 `UnexpectedContent`를 돌려준다. 이전
    /// 세션이 있으면 교체하고 세대 번호를 1 올린다. 실패하면 세션과 세대는
    /// 그대로다.
    pub fn install_session(&self, verified: VerifiedSession) -> Result<(), TransportError> {
        if verified.origin != self.site_origin {
            return Err(TransportError::UnexpectedContent(
                "the clearance session was verified for another site origin".to_string(),
            ));
        }
        let generation = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if verified.route_generation != state.route_start_generation {
                return Err(TransportError::NetworkChanged);
            }
            state.session = Some(verified.session);
            state.generation += 1;
            state.generation
        };
        self.session_changes.send_replace(generation);
        Ok(())
    }

    /// 요청에 붙일 헤더를 구성한다.
    ///
    /// 세션의 User-Agent 정책: 세션이 있는 동안에는 **모든 호스트**에 WebView2의
    /// User-Agent를 쓴다. 스파이크가 문서와 `cdn.imagedeliveries.com` **Slide**
    /// 모두에서 WebView2 UA로 성공했고, **Slide** URL이나 이미지 서버가 브라우저
    /// 세션과 같은 클라이언트를 기대할 수 있기 때문이다. 반면 `Cookie`는 설정된
    /// 사이트 출처와 정확히 같을 때만 붙는다. 세션이 없으면 모든 호스트에 앱의
    /// User-Agent를 쓴다.
    fn build_request(
        &self,
        client: &reqwest::Client,
        url: &Url,
        kind: ResourceKind,
        session: Option<&ClearanceSession>,
    ) -> Result<reqwest::RequestBuilder, TransportError> {
        let user_agent = session
            .map(ClearanceSession::user_agent)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(APP_USER_AGENT);
        let user_agent = HeaderValue::from_str(user_agent).map_err(|_| {
            TransportError::RequestFailed(
                "the User-Agent header value is not valid HTTP".to_string(),
            )
        })?;
        let mut builder = client
            .get(url.clone())
            .header(USER_AGENT, user_agent)
            .header(ACCEPT_LANGUAGE, ACCEPT_LANGUAGE_VALUE);
        match kind {
            ResourceKind::Document => {
                builder = builder.header(ACCEPT, DOCUMENT_ACCEPT);
            }
            ResourceKind::Slide => {
                // 이미지 서버는 사이트 루트를 Referer로 요구한다(스파이크와 동일).
                builder = builder
                    .header(ACCEPT, SLIDE_ACCEPT)
                    .header(REFERER, self.site_origin.root_url().as_str());
            }
        }
        if self.site_origin.matches(url) {
            if let Some(session) = session {
                if let Some(cookie_header) = session.cookie_header() {
                    let cookie = HeaderValue::from_str(&cookie_header).map_err(|_| {
                        TransportError::RequestFailed(
                            "the clearance cookie header is not a valid HTTP header value"
                                .to_string(),
                        )
                    })?;
                    builder = builder.header(COOKIE, cookie);
                }
            }
        }
        Ok(builder)
    }

    /// 요청 URL이 지원하는 스킴이고 `loopback_only` 제한을 지키는지 검사한다.
    /// 첫 요청·리다이렉트 홉과 `probe`가 같은 곳에서 이 검사를 거친다.
    fn check_url(&self, url: &Url, redirected: bool) -> Result<(), TransportError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(TransportError::UnexpectedContent(
                "unsupported URL scheme".to_string(),
            ));
        }
        if self.loopback_only && !is_loopback_host(url) {
            return Err(loopback_refusal(redirected));
        }
        Ok(())
    }

    /// `redirects`가 [`RedirectScope::SiteOriginOnly`]이면 사이트 출처 밖
    /// 리다이렉트를 따르지 않는다.
    ///
    /// 한 번의 요청과 리다이렉트 추적을 수행한다. 리다이렉트 사슬은 하나의
    /// 요청으로 앱 전체 자리 하나를 쓰며, 응답 본문을 다 받거나 버릴 때까지 그
    /// 자리를 유지한다. 보내기 직전마다 서버별 `429` 대기와(해당 요청이면)
    /// 보류를 다시 확인하고, 자리를 기다리거나 게이트를 기다린 뒤에는 그 시점의
    /// 세션과 세대를 쓴다. 응답 자동 재시도는 호출자(엔진)가 하고, 여기서는
    /// 429를 받은 서버의 대기 시각만 기록한다. 응답 헤더를 받기 전에 다시 쓰는
    /// 연결이 끊긴 경우에는 보내기 전 확인을 다시 거쳐 같은 요청을 다시 보낸다.
    /// 응답 본문을 다 읽기 전 연결이 끊긴 경우와 리다이렉트 처리 실패는 여기서
    /// 바로 끝난다.
    async fn fetch_with_session(
        &self,
        route: &RouteSnapshot,
        request: &SiteRequest,
        session_source: SessionSource<'_>,
        redirects: RedirectScope,
        body: BodyOptions<'_>,
        generation: &mut u64,
    ) -> Result<SiteResponse, TransportError> {
        const MAX_REDIRECTS: usize = 10;
        let network = &route.network;
        let route_generation = route.route_generation;
        let tracking = current_request_tracking();
        let side = if body.max_body_bytes.is_some() {
            RequestSide::Cover
        } else {
            request_side_from_tracking(&tracking)
        };
        let mut slot: Option<RequestSlotPermit> = None;
        let connections = if body.max_body_bytes.is_some() {
            &network.cover_connections
        } else {
            &network.connections
        };
        let mut send = SendState {
            connections,
            tracking: &tracking,
            side: &side,
            slot: &mut slot,
        };

        let mut url = request.url.clone();
        let mut redirects_followed = 0usize;
        loop {
            self.check_url(&url, false)?;
            let (response, sent_at) = self
                .send_with_retry(
                    route,
                    &url,
                    request.kind,
                    session_source,
                    &mut send,
                    generation,
                )
                .await?;
            let status = response.status();
            let headers = response.headers().clone();
            if status == StatusCode::PROXY_AUTHENTICATION_REQUIRED
                && url.scheme() == "http"
                && matches!(network.resolver.route_for(&url), ProxyRoute::Proxy(_))
            {
                return Err(TransportError::ProxyBlocked);
            }
            // 429에 챌린지가 함께 오면 챌린지로 분류하되, 응답을 보낸 서버의
            // 대기는 다른 429와 똑같이 기록한다.
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = parse_retry_after(&headers);
                self.note_rate_limit_for_generation(
                    &url,
                    retry_after,
                    tracking.rate_limit_response_index,
                    tracking.response_retry_index,
                    route_generation,
                );
                if is_challenge(&headers) {
                    return Err(TransportError::ChallengeRequired(url));
                }
                return Err(TransportError::RateLimited { retry_after });
            }
            // 챌린지가 리다이렉트와 함께 올 수 있으므로 Location을 따르기 전에
            // 처리한다. 챌린지 URL은 이 홉의 URL이다.
            if is_challenge(&headers) {
                return Err(TransportError::ChallengeRequired(url));
            }

            let is_redirect = matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            );
            if is_redirect {
                if let Some(location) = headers.get(LOCATION) {
                    let location = location.to_str().map_err(|_| {
                        TransportError::UnexpectedContent(
                            "redirect has a non-text Location header".to_string(),
                        )
                    })?;
                    let next = url.join(location.trim()).map_err(|_| {
                        TransportError::UnexpectedContent(
                            "redirect has an invalid Location URL".to_string(),
                        )
                    })?;
                    if redirects == RedirectScope::SiteOriginOnly
                        && !self.site_origin.matches(&next)
                    {
                        return Err(TransportError::UnexpectedContent(
                            "the clearance verification redirect leaves the configured site origin"
                                .to_string(),
                        ));
                    }
                    if redirects_followed >= MAX_REDIRECTS {
                        return Err(TransportError::RequestFailed(format!(
                            "too many redirects (more than {MAX_REDIRECTS})"
                        )));
                    }
                    self.check_url(&next, true)?;
                    redirects_followed += 1;
                    url = next;
                    continue;
                }
            }

            if status == StatusCode::FORBIDDEN {
                return Err(TransportError::AccessDenied);
            }
            if status == StatusCode::NOT_FOUND {
                return Err(TransportError::NotFound);
            }
            if !status.is_success() {
                return Err(TransportError::HttpError {
                    status: status.as_u16(),
                });
            }
            if status != StatusCode::OK {
                return Err(TransportError::UnexpectedContent(format!(
                    "the server returned HTTP {status} instead of 200 OK"
                )));
            }
            let final_url = response.url().clone();
            let bytes = self
                .read_response_body(response, body.on_body_bytes, body.max_body_bytes)
                .await?;
            return Ok(SiteResponse {
                bytes,
                final_url,
                sent_at,
            });
        }
    }

    /// 응답 본문을 읽는다. 각 읽기가 `read_timeout` 동안 멈추면
    /// [`TransportError::ResponseTimeout`]으로 끝나고, 본문 전체 시간에는
    /// 제한을 걸지 않는다. 청크를 받을 때마다 `on_body_bytes`에 그 청크의
    /// 바이트 수를 알린다.
    async fn read_response_body(
        &self,
        mut response: reqwest::Response,
        on_body_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
        max_body_bytes: Option<usize>,
    ) -> Result<Vec<u8>, TransportError> {
        let mut bytes = Vec::new();
        loop {
            match tokio::time::timeout(self.read_timeout, response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    if let Some(limit) = max_body_bytes {
                        if bytes.len().saturating_add(chunk.len()) > limit {
                            return Err(TransportError::UnexpectedContent(format!(
                                "the response body exceeds the {limit}-byte limit"
                            )));
                        }
                    }
                    bytes.extend_from_slice(&chunk);
                    if let Some(on_body_bytes) = on_body_bytes {
                        on_body_bytes(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
                    }
                }
                Ok(Ok(None)) => return Ok(bytes),
                Ok(Err(error)) => {
                    let timed_out = error.is_timeout();
                    let error = error.without_url();
                    return Err(if timed_out {
                        TransportError::ResponseTimeout(format!(
                            "timed out while reading the response body: {error}"
                        ))
                    } else {
                        TransportError::RequestFailed(format!(
                            "could not read response body: {error}"
                        ))
                    });
                }
                Err(_) => {
                    return Err(TransportError::ResponseTimeout(format!(
                        "timed out while reading the response body after {:?}",
                        self.read_timeout
                    )));
                }
            }
        }
    }

    /// 이 서버가 `429` 대기 중이거나 지켜야 할 보류가 있으면 풀릴 때까지
    /// 기다린다. 표지 요청은 `429` 대기 중인 서버로 보내지 않고 기다리지도
    /// 않으며 바로 `RateLimitUnsent`로 거부한다. 잠금을 쥔 채 기다리지 않으며,
    /// 막히면 이 요청이 들고 있던 앱 전체 요청 자리와 공유 연결 예산을 놓아
    /// 대기 시간이 자리·예산에 들지 않게 한다. 막히지 않았으면 기다리지 않고
    /// 바로 돌아온다.
    async fn wait_for_gate(
        &self,
        url: &Url,
        tracking: &RequestTracking,
        side: &RequestSide,
        budget: &Arc<BudgetSlot>,
        slot: &mut Option<RequestSlotPermit>,
    ) -> Result<(), TransportError> {
        let origin = origin_key(url);
        let waiter = tracking.waiter.as_ref();
        let mut registration = WaiterRegistration {
            gate: &self.rate_limit_gate,
            waiter: waiter.cloned(),
            request: tracking.waiter_request,
        };
        let mut changed = self.rate_limit_gate.subscribe();
        let mut hold_rx = if tracking.hold_gated {
            self.rate_limit_gate.hold_receiver()
        } else {
            None
        };
        loop {
            match self.gate_block(&origin, tracking.hold_gated) {
                Some(GateBlock::Hold) => {
                    *budget
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                    let _ = slot.take();
                    // 요청이 아직 나가지 않았으므로 등록은 남긴다. 엔진의 요청
                    // 흐름이 보류를 다시 기다리거나 끝날 때 지운다.
                    registration.waiter = None;
                    return Err(TransportError::HoldBlocked);
                }
                Some(GateBlock::RateLimited(deadline)) => {
                    *budget
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                    let _ = slot.take();
                    if matches!(side, RequestSide::Cover) {
                        return Err(TransportError::RateLimitUnsent {
                            retry_after: deadline.instant.saturating_duration_since(Instant::now()),
                        });
                    }
                    if let Some(waited) = &tracking.rate_limit_waited {
                        waited.store(true, Ordering::SeqCst);
                    }
                    if let Some(waiter) = waiter {
                        self.rate_limit_gate.set_waiter_origin(
                            waiter,
                            tracking.waiter_request,
                            Some(origin.clone()),
                        );
                    }
                    tokio::select! {
                        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline.instant)) => {}
                        _ = changed.changed() => {}
                        hold_closed = async {
                            match hold_rx.as_mut() {
                                Some(receiver) => receiver.changed().await.is_err(),
                                None => std::future::pending::<bool>().await,
                            }
                        } => {
                            if hold_closed {
                                hold_rx = None;
                            }
                        }
                    }
                    continue;
                }
                None => return Ok(()),
            }
        }
    }

    /// 이 서버의 `429` 대기와(지켜야 하는 요청이면) 보류를 하나로 판정한다.
    fn gate_block(&self, origin: &str, hold_gated: bool) -> Option<GateBlock> {
        if hold_gated && self.rate_limit_gate.hold_is_set() {
            return Some(GateBlock::Hold);
        }
        self.rate_limit_gate
            .deadline_for(origin)
            .filter(|deadline| deadline.instant > Instant::now())
            .map(GateBlock::RateLimited)
    }

    /// 응답을 보낸 서버의 `429` 대기 시각을 기록한다. `Retry-After`가 있으면
    /// 그 값, 없거나 읽을 수 없으면 10·20·40초 백오프를 쓰며, 이미 더 늦은
    /// 대기가 있으면 그대로 둔다.
    #[cfg(test)]
    fn note_rate_limit(
        &self,
        url: &Url,
        retry_after: Option<Duration>,
        rate_limit_index: u32,
        response_retry_index: usize,
    ) {
        self.note_rate_limit_for_generation(
            url,
            retry_after,
            rate_limit_index,
            response_retry_index,
            self.route_generation(),
        );
    }

    fn note_rate_limit_for_generation(
        &self,
        url: &Url,
        retry_after: Option<Duration>,
        rate_limit_index: u32,
        response_retry_index: usize,
        route_generation: u64,
    ) {
        let origin = origin_key(url);
        let delay = match retry_after {
            Some(retry_after) => {
                // 짧거나 지난 `Retry-After`도 기존 응답 재시도 간격(기본
                // 1·2·4초)보다 짧게 기다리지 않는다.
                let backoff = jittered_response_retry_delay(
                    self.retry.response_retry_initial_delay,
                    response_retry_index.min(MAX_RESPONSE_RETRIES - 1),
                    RandomState::new().hash_one(response_retry_index),
                );
                retry_after.max(backoff)
            }
            None => jittered_rate_limit_delay(
                self.retry.rate_limit_retry_initial_delay,
                rate_limit_index,
                RandomState::new().hash_one((rate_limit_index, origin.as_str())),
            ),
        };
        self.rate_limit_gate
            .extend_deadline(origin, delay, route_generation);
    }

    /// 요청을 보내고, 연결 수립 중 끊김·시간 초과는 예산 안에서 다시 시도하며,
    /// 응답 헤더를 받기 전에 다시 쓰는 연결이 끊긴 경우에도 같은 요청을 다시
    /// 보낸다.
    ///
    /// 첫 시도는 즉시 시작한다. 재시도 가능한 연결 수립 실패 뒤 예산의 마감이
    /// 지났으면 포기하고, 아니면 `interval`만큼 쉰 뒤 다음 시도를 시작한다. 마지막
    /// 시도는 마감을 넘겨 끝날 수 있지만, 그 시도 자체의 연결 제한은
    /// `attempt_timeout` 그대로다.
    ///
    /// 호스트의 연결 수립은 커넥터 층이 한 번에 하나만 하도록 조정한다. 같은
    /// 호스트의 다른 요청은 살아 있는 예산에 합류하고, 호스트가 다르면 서로
    /// 기다리지 않는다. 예산을 다 쓰면 함께
    /// [`TransportError::ConnectionResetExhausted`]로 끝난다.
    ///
    /// 다시 쓰는 연결이 끊긴 경우는 응답 자동 재시도 횟수를 쓰지 않고 다음
    /// 반복에서 보내기 전 확인과 그 시점의 세션을 다시 거친다. 새로 만든
    /// 연결에서 같은 일이 생기면 다시 보내지 않는다.
    ///
    /// 첫 전송과 연결 재시도는 보내기 전에 `ensure_slot_and_gate`로 앱 전체
    /// 요청 자리를 얻고 서버별 `429` 대기와 보류를 확인한다. 연결을 맺는 중과
    /// 연결 재시도 사이의 간격에는 자리를 들고 있을 수 있고, `429`·보류를
    /// 기다리는 동안에는 자리를 놓는다. 재시도 루프는 이 future 안에서 돈다.
    /// 호출자가 future를 버리면 진행 중인 연결 시도와 `sleep`이 함께 즉시
    /// 취소되고 들고 있던 자리도 놓인다.
    async fn send_with_retry(
        &self,
        route: &RouteSnapshot,
        url: &Url,
        kind: ResourceKind,
        session_source: SessionSource<'_>,
        send: &mut SendState<'_>,
        generation: &mut u64,
    ) -> Result<(reqwest::Response, TokioInstant), TransportError> {
        let network = &route.network;
        let route_generation = route.route_generation;
        let origin = send.connections.origin(url);
        // 이 요청이 재시도 사이에도 들고 있는 예산. 커넥터 층이 합류한 예산으로
        // 바꿔 둔다. 요청이 모두 사라지면 Weak가 죽어 다음 요청이 새 예산을 쓴다.
        let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
        let mut retry_delay = Duration::ZERO;
        loop {
            self.ensure_slot_and_gate(url, send.tracking, &budget, send.side, &mut *send.slot)
                .await?;
            // 대기 뒤에 나가는 요청은 그 시점의 세션과 세대를 쓴다.
            let (session, sent_generation) = match session_source {
                SessionSource::Current => self.session_for_route(route_generation)?,
                SessionSource::Fixed(session) => {
                    let (_, sent_generation) = self.session_for_route(route_generation)?;
                    (Some(session.clone()), sent_generation)
                }
            };
            let route = network.resolver.route_for(url);
            let request = self.build_request(
                network.client_for_route(&route),
                url,
                kind,
                session.as_ref(),
            )?;
            *generation = sent_generation;
            let attempt = self
                .send_in_connection_context(
                    &origin,
                    &budget,
                    retry_delay,
                    request.send(),
                    send.tracking.first_request.clone(),
                )
                .await;
            match attempt.result {
                Ok(response) => return Ok(response),
                Err(SendFailure::HeaderTimeout) => {
                    return Err(TransportError::ResponseTimeout(format!(
                        "timed out while waiting for response headers after {:?}",
                        self.read_timeout
                    )));
                }
                Err(SendFailure::Request(error)) => {
                    if is_retryable_connect_failure(&error) {
                        let current = budget
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .clone()
                            .expect(
                                "a retryable connect failure must come from the connector layer",
                            );
                        if Instant::now() >= current.deadline {
                            return Err(TransportError::ConnectionResetExhausted);
                        }
                        retry_delay = self.retry.interval;
                    } else if is_proxy_route_failure(&error, &route, url) {
                        return Err(TransportError::ProxyBlocked);
                    } else if attempt.reused_connection && is_connection_closed_failure(&error) {
                        // 다시 쓰는 연결이 응답 헤더 전에 끊긴 경우 같은 요청을 다시
                        // 보낸다. 응답 자동 재시도 횟수를 쓰지 않고, 다음 반복에서
                        // 429 대기·보류·자리와 그 시점의 세션을 다시 확인한다.
                        retry_delay = Duration::ZERO;
                    } else {
                        return Err(map_request_error(error));
                    }
                }
            }
        }
    }

    /// 한 번의 `request.send()`를 이 요청의 호스트·예산 문맥 안에서 보내고,
    /// 응답 헤더를 연결 문맥이 정한 마감까지 기다린다.
    async fn send_in_connection_context(
        &self,
        origin: &Arc<OriginConnections>,
        budget: &Arc<BudgetSlot>,
        retry_delay: Duration,
        send: impl Future<Output = Result<reqwest::Response, reqwest::Error>>,
        first_request: Option<Arc<FirstRequestTicket>>,
    ) -> SendAttemptResult {
        let header = HeaderDeadline::new(self.read_timeout);
        let deadlines = header.subscribe();
        let context = ConnectionContext {
            origin: Arc::clone(origin),
            budget: Arc::clone(budget),
            attempt_timeout: self.retry.attempt_timeout,
            budget_duration: self.retry.budget,
            retry_delay,
            header: Arc::clone(&header),
        };
        let send = FirstRequestSendRelease {
            inner: Box::pin(send),
            header: Arc::clone(&header),
            ticket: first_request,
        };
        let result = wait_for_headers(
            deadlines,
            &header,
            budget,
            CONNECTION_CONTEXT.scope(context, send),
        )
        .await;
        let reused_connection = header.used_reused_connection();
        let keep_budget = matches!(
            &result,
            Err(SendFailure::Request(error)) if is_retryable_connect_failure(error)
        );
        header.finish_attempt(budget, keep_budget);
        let sent_at = header.sent_at();
        SendAttemptResult {
            result: result.map(|response| (response, sent_at)),
            reused_connection,
        }
    }

    /// 서버별 `429` 대기와 보류가 풀렸는지 확인하고 앱 전체 자리를 얻는다. 자리를
    /// 기다리는 사이에 게이트나 보류가 시작되면 대기열에서 빠져 다시 게이트를
    /// 기다리고, 보류라면 요청을 보내지 않는다. 관계없는 게이트 알림에는 같은
    /// 대기 순서를 지키며 계속 기다린다. 표지 요청은 자리를 기다리는 사이 그
    /// 서버의 `429` 대기가 시작되면 자리를 얻지 않고 바로 거부한다.
    async fn ensure_slot_and_gate(
        &self,
        url: &Url,
        tracking: &RequestTracking,
        budget: &Arc<BudgetSlot>,
        side: &RequestSide,
        slot: &mut Option<RequestSlotPermit>,
    ) -> Result<(), TransportError> {
        let origin = origin_key(url);
        loop {
            self.wait_for_gate(url, tracking, side, budget, slot)
                .await?;
            if slot.is_some() {
                return Ok(());
            }
            if let Some(ticket) = &tracking.first_request {
                if self
                    .wait_for_gate_or_completion(&origin, tracking, ticket.wait_turn())
                    .await
                    .is_none()
                {
                    continue;
                }
            }
            if let Some(permit) = self
                .wait_for_gate_or_completion(
                    &origin,
                    tracking,
                    self.request_slots.acquire(side.clone()),
                )
                .await
            {
                *slot = Some(permit);
            }
        }
    }

    /// 자리나 첫 요청 차례를 기다리는 동안 그 서버의 `429` 대기나(보류를 지키는
    /// 요청이면) 보류가 시작되면 기다리기를 그만두고 `None`을 돌려준다.
    /// 관계없는 게이트 알림에는 같은 기다리기를 이어 간다.
    async fn wait_for_gate_or_completion<F, T>(
        &self,
        origin: &str,
        tracking: &RequestTracking,
        wait: F,
    ) -> Option<T>
    where
        F: Future<Output = T>,
    {
        let mut gate_changes = self.rate_limit_gate.subscribe();
        let _ = gate_changes.borrow_and_update();
        let mut hold_rx = if tracking.hold_gated {
            self.rate_limit_gate.hold_receiver()
        } else {
            None
        };
        tokio::pin!(wait);
        loop {
            if self.gate_block(origin, tracking.hold_gated).is_some() {
                return None;
            }
            tokio::select! {
                value = &mut wait => return Some(value),
                _ = gate_changes.changed() => {}
                hold_closed = async {
                    match hold_rx.as_mut() {
                        Some(receiver) => receiver.changed().await.is_err(),
                        None => std::future::pending::<bool>().await,
                    }
                } => {
                    if hold_closed {
                        hold_rx = None;
                    }
                }
            }
        }
    }

    /// 응답 실패 뒤 자동 재시도의 대기 시간. 응답 시간 초과·`5xx`·`429`만 최대
    /// [`MAX_RESPONSE_RETRIES`]번 더 시도할 수 있다. 응답 시간 초과와 `5xx`는
    /// 기존 지수 백오프(기본 1·2·4초)를 쓰고, `429`의 실제 대기는 응답을 받은
    /// 서버의 게이트가 `Retry-After` 또는 10·20·40초로 정하므로 여기서는 재시도
    /// 가능 여부만 알린다.
    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        if retry_index >= MAX_RESPONSE_RETRIES {
            return None;
        }
        if matches!(error, TransportError::RateLimited { .. }) {
            return Some(Duration::ZERO);
        }
        let retryable = matches!(
            error,
            TransportError::ResponseTimeout(_) | TransportError::HttpError { status: 500..=599 }
        );
        if !retryable {
            return None;
        }
        Some(jittered_response_retry_delay(
            self.retry.response_retry_initial_delay,
            retry_index,
            RandomState::new().hash_one(retry_index),
        ))
    }
}

/// 일반 요청은 대기 뒤에 그 시점의 현재 세션을 읽고, 인증 확인은 확인할
/// 후보 세션을 고정해 쓴다.
#[derive(Clone, Copy)]
enum SessionSource<'a> {
    Current,
    Fixed(&'a ClearanceSession),
}

#[derive(Clone, Copy)]
struct BodyOptions<'a> {
    on_body_bytes: Option<&'a (dyn Fn(u64) + Send + Sync)>,
    max_body_bytes: Option<usize>,
}

/// 한 번의 `request.send()` 결과.
enum SendFailure {
    /// 연결은 준비됐지만 응답 헤더가 `read_timeout` 안에 오지 않았다.
    HeaderTimeout,
    /// 전송·연결 오류.
    Request(reqwest::Error),
}

/// 한 번의 `request.send()` 결과와 그 시도가 풀의 연결을 다시 쓴 것인지 여부.
struct SendAttemptResult {
    result: Result<(reqwest::Response, TokioInstant), SendFailure>,
    reused_connection: bool,
}

/// `send()`가 응답 헤더를 받을 때까지 기다리되, 연결 문맥이 정한 마감을
/// 넘기면 [`SendFailure::HeaderTimeout`]으로 끝낸다. 갈아탄 연결로 전환된
/// 것이 확인되면 그 시도의 응답 대기 시간이 연결 예산에 들지 않도록 예산 칸을
/// 비운다.
async fn wait_for_headers<F>(
    mut deadlines: watch::Receiver<Option<Instant>>,
    header: &HeaderDeadline,
    budget: &BudgetSlot,
    send: F,
) -> Result<reqwest::Response, SendFailure>
where
    F: Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    tokio::pin!(send);
    loop {
        header.release_detached_budget(budget);
        let deadline = *deadlines.borrow_and_update();
        match deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    result = &mut send => return result.map_err(SendFailure::Request),
                    changed = deadlines.changed() => {
                        changed.expect("the header deadline channel closes after the send");
                    }
                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                        if *deadlines.borrow_and_update() == Some(deadline)
                            && Instant::now() >= deadline
                        {
                            return Err(SendFailure::HeaderTimeout);
                        }
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    result = &mut send => return result.map_err(SendFailure::Request),
                    changed = deadlines.changed() => {
                        changed.expect("the header deadline channel closes after the send");
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 호스트별 연결 차례와 예산 (커넥터 층)
// ---------------------------------------------------------------------------

/// 한 호스트의 연결 수립 예산. 살아 있는 요청이 함께 쓰고, 마감만 둔다.
struct Budget {
    deadline: Instant,
}

/// 한 요청이 재시도 사이에도 들고 있는 예산 칸. 커넥터 층이 합류한 예산으로 채운다.
type BudgetSlot = StdMutex<Option<Arc<Budget>>>;

/// 호스트마다 하나씩 두는 연결 차례와 현재 예산. 호스트가 다르면 서로 기다리지 않는다.
#[derive(Default)]
struct ConnectionCoordinator {
    origins: StdMutex<HashMap<String, Arc<OriginConnections>>>,
}

impl ConnectionCoordinator {
    fn origin(&self, url: &Url) -> Arc<OriginConnections> {
        let key = origin_key(url);
        let mut origins = self
            .origins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(origins.entry(key).or_insert_with(OriginConnections::new))
    }
}

/// 연결 풀이 호스트를 구분하는 키. 스킴·호스트·포트가 모두 같아야 같은 연결을 쓴다.
pub(crate) fn origin_key(url: &Url) -> String {
    format!(
        "{}://{}:{}",
        url.scheme(),
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or(0)
    )
}

/// 호스트 하나의 새 연결 차례와 예산.
struct OriginConnections {
    /// 새 연결을 실제로 만들 때 한 번에 하나만 하도록 잡는 차례.
    turn: tokio::sync::Mutex<()>,
    /// 지금 살아 있는 예산. 요청이 모두 사라지면 `Weak`가 죽어 다음 요청이 새
    /// 예산을 시작한다. 연결이 맺어지면 비운다.
    budget: StdMutex<Weak<Budget>>,
}

impl OriginConnections {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            turn: tokio::sync::Mutex::new(()),
            budget: StdMutex::new(Weak::new()),
        })
    }

    /// 살아 있는 예산에 합류해 이 요청의 예산 칸(`slot`)에 적고 돌려준다.
    /// 없으면 지금부터 `duration`만큼의 예산을 만든다.
    fn join_budget(&self, slot: &BudgetSlot, duration: Duration) -> Arc<Budget> {
        let budget = {
            let mut current = self
                .budget
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(budget) = current.upgrade() {
                budget
            } else {
                let budget = Arc::new(Budget {
                    deadline: Instant::now() + duration,
                });
                *current = Arc::downgrade(&budget);
                budget
            }
        };
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::clone(&budget));
        budget
    }

    /// 이 예산으로 연결이 맺어졌다. 다음 요청은 새 예산을 시작한다.
    fn finish_budget(&self, budget: &Arc<Budget>) {
        let mut current = self
            .budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current
            .upgrade()
            .is_some_and(|current| Arc::ptr_eq(&current, budget))
        {
            *current = Weak::new();
        }
    }
}

/// 요청의 `send()`에서 커넥터 층으로 넘기는 호스트와 예산.
#[derive(Clone)]
struct ConnectionContext {
    origin: Arc<OriginConnections>,
    /// 이 요청이 지금 쓰는 예산. 커넥터 층이 합류한 예산으로 바꿔 둔다.
    budget: Arc<BudgetSlot>,
    attempt_timeout: Duration,
    budget_duration: Duration,
    /// 이번 시도 전에 기다릴 간격. 첫 시도는 0이고, 재시도는 정책의 `interval`이다.
    retry_delay: Duration,
    /// 응답 헤더 제한 시각. 요청 전송과 커넥터 층이 함께 갱신한다.
    header: Arc<HeaderDeadline>,
}

tokio::task_local! {
    static CONNECTION_CONTEXT: ConnectionContext;
}

/// 응답 헤더를 기다릴 시각. 요청과 커넥터 층이 함께 갱신한다.
///
/// 풀의 연결을 바로 쓰면 만들 때부터 `read_timeout`이 걸린다. 커넥터가
/// 불리면 새 연결을 기다리는 동안 제한을 풀고 연결이 준비됐을 때 다시 건다.
/// 커넥터가 불렸지만 풀 체크아웃이 이겨 요청이 풀 연결로 나가면 그 사실을
/// 알아채 마감을 건다. 한 전송 시도 안의 호출 번호로 지금 유효한 커넥터
/// 호출을 구분하므로, 새 호출이나 다음 시도에 밀려 버려진 호출은 이 시도의
/// 응답 제한·연결 구분·전송 시각을 바꾸지 않는다. `phase`와 응답 제한은 같은
/// 잠금 안에서 함께 바꾸므로 둘이 어긋난 채 남지 않는다.
struct HeaderDeadline {
    read_timeout: Duration,
    deadline: watch::Sender<Option<Instant>>,
    phase: StdMutex<AttemptPhase>,
    next_call_id: AtomicU64,
    /// 이 전송 시도가 서버로 나간 시각. 나간 때를 정확히 알 수 없으면
    /// 이 전송 시도를 시작한 때로 둔다.
    sent_at: StdMutex<TokioInstant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttemptPhase {
    /// 이 시도에서 새 연결을 완성한 호출이 없거나 시도가 끝났다.
    Idle,
    /// 이 호출이 지금 유효한 새 연결 시도다.
    Connecting(u64),
    /// 유효한 호출이 새 연결을 완성했다.
    Connected,
    /// 유효한 호출이 풀 연결로 갈아타 버려졌다.
    Detached,
}

impl HeaderDeadline {
    fn new(read_timeout: Duration) -> Arc<Self> {
        let (deadline, _) = watch::channel(Some(Instant::now() + read_timeout));
        Arc::new(Self {
            read_timeout,
            deadline,
            phase: StdMutex::new(AttemptPhase::Idle),
            next_call_id: AtomicU64::new(0),
            sent_at: StdMutex::new(TokioInstant::now()),
        })
    }

    fn phase(&self) -> StdMutexGuard<'_, AttemptPhase> {
        self.phase
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn subscribe(&self) -> watch::Receiver<Option<Instant>> {
        self.deadline.subscribe()
    }

    fn record_sent(&self, sent_at: TokioInstant) {
        *self
            .sent_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sent_at;
    }

    fn sent_at(&self) -> TokioInstant {
        *self
            .sent_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 새 커넥터 호출을 지금 유효한 호출로 삼는다. 이전 호출은 호출 번호가
    /// 달라져 스스로 끝나며, 새 연결을 기다리는 동안 응답 제한을 푼다.
    fn begin_call(&self) -> u64 {
        let mut phase = self.phase();
        let call_id = self.next_call_id.fetch_add(1, Ordering::SeqCst) + 1;
        *phase = AttemptPhase::Connecting(call_id);
        self.deadline.send_replace(None);
        call_id
    }

    /// 새 연결을 완성한 커넥터 호출이 지금 유효한 호출이다. 지금부터 응답
    /// 헤더에 `read_timeout` 전체를 주고 전송 시각을 연결이 준비된 때로 적는다.
    fn connected(&self, origin: &OriginConnections, budget: &Arc<Budget>) {
        let mut phase = self.phase();
        *phase = AttemptPhase::Connected;
        self.deadline
            .send_replace(Some(Instant::now() + self.read_timeout));
        self.record_sent(TokioInstant::now());
        drop(phase);
        origin.finish_budget(budget);
    }

    /// 커넥터가 불렸지만 풀의 연결이 먼저 준비되어 요청이 그 연결로 나간다.
    /// 지금 유효한 호출이면 버려진 것으로 표시하고 같은 잠금 안에서 지금부터
    /// 응답 헤더 제한을 건다. 새 호출에 밀린 호출은 아무것도 바꾸지 않는다.
    /// 예산 칸은 이 시도의 `wait_for_headers`가 비우므로 다른 시도의 예산 칸을
    /// 건드리지 않는다. 전송 시각은 이미 실제보다 이른 시각으로 두었으므로
    /// 늦게 덮어쓰지 않는다.
    fn detached(&self, call_id: u64) -> bool {
        let mut phase = self.phase();
        if !matches!(*phase, AttemptPhase::Connecting(id) if id == call_id) {
            return false;
        }
        *phase = AttemptPhase::Detached;
        self.deadline
            .send_replace(Some(Instant::now() + self.read_timeout));
        true
    }

    /// 이 전송 시도가 풀의 연결을 다시 썼는지 돌려준다. 새 연결을 맺은 커넥터
    /// 호출이 없었거나 아직 완성되지 않았으면 풀 연결로 본다.
    fn used_reused_connection(&self) -> bool {
        !matches!(*self.phase(), AttemptPhase::Connected)
    }

    /// 이 시도가 풀 연결로 갈아탔으면 응답 대기 시간이 연결 예산에 들지 않게
    /// 예산 칸을 비운다.
    fn release_detached_budget(&self, budget: &BudgetSlot) {
        if matches!(*self.phase(), AttemptPhase::Detached) {
            *budget
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }

    /// 전송 시도가 끝났다. 진행 중인 커넥터 호출을 더 이상 유효하지 않게 하고,
    /// 연결 예산 확인이 필요 없는 경우 예산 칸을 비운다.
    fn finish_attempt(&self, budget: &BudgetSlot, keep_budget: bool) {
        *self.phase() = AttemptPhase::Idle;
        if !keep_budget {
            *budget
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }
}

/// 요청 차례 표를 요청이 전송 단계에 들어가면 넘긴다. 새 연결을 기다리는
/// 동안과 연결 시도가 실패해 다시 시도하는 동안, 그리고 연결 예산을 다 써서
/// `Network blocked` 보류에 들어가 다시 보내는 동안에는 차례를 쥐고, 연결이
/// 준비됐거나 이미 있는 연결로 요청을 보내기 시작하면 넘긴다. 응답 헤더가
/// 오기를 기다리지 않는다. 최종 실패나 취소로 더 나가지 않게 되면
/// `fetch_with_clearance`나 `FirstRequestGuard`가 넘긴다.
struct FirstRequestSendRelease<F> {
    inner: Pin<Box<F>>,
    header: Arc<HeaderDeadline>,
    ticket: Option<Arc<FirstRequestTicket>>,
}

impl<F: Future> Future for FirstRequestSendRelease<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = self.inner.as_mut().poll(cx);
        let release = self.header.deadline.borrow().is_some();
        if release {
            if let Some(ticket) = &self.ticket {
                ticket.release();
            }
        }
        result
    }
}

type ConnectorFuture<T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;

/// 커넥터 호출 future. 폴링될 때마다 아직 `send()`를 부른 태스크 안인지
/// 확인한다. 풀 체크아웃 경합에서 이기면 hyper-util이 커넥터 호출을 별도
/// 태스크로 넘기므로 task-local이 사라진 것으로 그 경로를 알아챈다. 그런
/// 호출은 이 폴링에서 내부 future를 폴링하지 않고 끝나며, 내부 future를 그
/// 자리에서 버려 연결 차례와 예산 참조를 바로 놓는다. 따라서 내부 future가
/// 실행되는 동안에는 그 호출이 항상 지금 유효한 호출이다.
struct ConnectorCall<T, E> {
    inner: Option<ConnectorFuture<T, E>>,
    header: Option<Arc<HeaderDeadline>>,
    call_id: u64,
}

impl<T, E: From<io::Error>> Future for ConnectorCall<T, E> {
    type Output = Result<T, E>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.as_mut().get_mut();
        if let Some(header) = &this.header {
            let in_send_task = CONNECTION_CONTEXT
                .try_with(|current| Arc::ptr_eq(&current.header, header))
                .unwrap_or(false);
            if !in_send_task {
                header.detached(this.call_id);
                this.inner = None;
                return Poll::Ready(Err(connection_cancelled().into()));
            }
        }
        let result = this
            .inner
            .as_mut()
            .expect("커넥터 호출의 내부 future는 남아 있어야 한다")
            .as_mut()
            .poll(cx);
        result
    }
}

/// 새 연결을 실제로 만들 때만 reqwest가 부르는 커넥터 층.
///
/// 요청 대상은 볼 수 없으므로 `request.send()`가 task-local로 넘긴 호스트와
/// 예산을 `call`에서 읽어 둔다. 풀에 쓸 수 있는 연결이 있으면 커넥터가 불리지
/// 않으므로 차례를 기다리지 않는다.
#[derive(Clone, Copy)]
struct ConnectionTurnLayer;

impl<S> Layer<S> for ConnectionTurnLayer {
    type Service = ConnectionTurnService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ConnectionTurnService { inner }
    }
}

#[derive(Clone)]
struct ConnectionTurnService<S> {
    inner: S,
}

impl<S, Req> Service<Req> for ConnectionTurnService<S>
where
    S: Service<Req> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Response: Send + 'static,
    S::Error: From<io::Error> + Send + 'static,
    Req: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Req) -> Self::Future {
        // task-local은 여기(요청 future의 poll 안)서 읽어 두고, 커넥터 작업이
        // 백그라운드로 넘어가도 값이 따라가게 한다.
        let context = CONNECTION_CONTEXT.try_with(Clone::clone).ok();
        let header = context.as_ref().map(|context| Arc::clone(&context.header));
        let call_id = context
            .as_ref()
            .map(|context| context.header.begin_call())
            .unwrap_or(0);
        let mut inner = self.inner.clone();
        let work = async move {
            let Some(context) = context else {
                return inner.call(request).await;
            };
            let ConnectionContext {
                origin,
                budget,
                attempt_timeout,
                budget_duration,
                retry_delay,
                header,
            } = context;
            // turn을 기다리는 동안 예산을 붙들려고 먼저 합류하고, 차례 뒤에는 그사이 성공으로 예산이 바뀌었을 수 있어 다시 합류한다.
            let _joined_before_turn = origin.join_budget(&budget, budget_duration);
            let _turn = origin.turn.lock().await;
            // 재시도 간격은 turn을 쥔 채 기다린다. 같은 호스트의 다른 요청이
            // 끼어들지 않으므로 예산을 함께 쓰는 요청들이 시도를 겹치게 늘리지 않는다.
            if !retry_delay.is_zero() {
                tokio::time::sleep(retry_delay).await;
            }
            // 차례를 기다리는 사이 다른 요청이 연결을 맺어 예산이 끝났으면 지금
            // 예산에 합류한다. 마감이 지났으면 연결하지 않고 끝낸다.
            let current = origin.join_budget(&budget, budget_duration);
            if Instant::now() >= current.deadline {
                return Err(connection_timed_out().into());
            }

            match tokio::time::timeout(attempt_timeout, inner.call(request)).await {
                Ok(Ok(response)) => {
                    header.connected(&origin, &current);
                    Ok(response)
                }
                Ok(Err(error)) => Err(error),
                Err(_elapsed) => Err(connection_timed_out().into()),
            }
        };
        Box::pin(ConnectorCall::<S::Response, S::Error> {
            inner: Some(Box::pin(work)),
            header,
            call_id,
        })
    }
}

/// 연결을 시작하지 않았거나 시도 제한을 넘긴 경우의 연결 시간 초과.
fn connection_timed_out() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "the connection attempt timed out")
}

/// 이 요청이 풀 연결로 갈아타거나 새 호출·새 시도에 밀려 버려진 커넥터 호출.
fn connection_cancelled() -> io::Error {
    io::Error::new(
        ErrorKind::ConnectionAborted,
        "the connection attempt was abandoned",
    )
}

/// 경로가 바뀔 때까지 기다린다. 이미 바뀌었으면 바로 돌아온다.
async fn wait_for_route_change(changes: &mut watch::Receiver<u64>, route_generation: u64) {
    loop {
        if *changes.borrow_and_update() != route_generation {
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// 이 요청 오류가 프록시 자체에 닿지 못했거나 프록시가 거절한 것인지 판단한다.
///
/// HTTP 터널의 `CONNECT` 실패와 SOCKS 연결 실패는 원인 사슬에 드러난다. 일반
/// HTTP 프록시로 보낸 평문 요청은 프록시에 연결하지 못한 오류가 곧 연결 오류다.
/// 터널이 열린 뒤의 TLS 인증서 오류처럼 목적지 쪽 실패는 `rustls` 오류가 사슬에
/// 있어 프록시 실패로 보지 않는다.
fn is_proxy_route_failure(error: &reqwest::Error, route: &ProxyRoute, url: &Url) -> bool {
    let ProxyRoute::Proxy(endpoint) = route else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let mut saw_proxy_marker = false;
    let mut saw_tls_error = false;
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = source {
        let text = current.to_string();
        let debug = format!("{current:?}");
        if text.starts_with("tunnel error:")
            || text.contains("error connecting to socks proxy")
            || text.contains("error resolving for socks proxy")
            || text.contains("socks proxy destination has no host")
        {
            saw_proxy_marker = true;
        }
        if current.downcast_ref::<rustls::Error>().is_some()
            || debug.contains("rustls")
            || debug.contains("InvalidCertificate")
            || debug.contains("CertificateError")
        {
            saw_tls_error = true;
        }
        source = current.source();
    }
    match endpoint.kind {
        ProxyKind::Socks4 | ProxyKind::Socks5 => saw_proxy_marker,
        ProxyKind::Http => saw_proxy_marker || (error.is_connect() && !saw_tls_error),
    }
}

#[async_trait]
impl SiteTransport for ReqwestSiteTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        self.fetch_impl(request, None, None).await
    }

    async fn fetch_with_progress(
        &self,
        request: SiteRequest,
        on_body_bytes: &(dyn Fn(u64) + Send + Sync),
    ) -> FetchOutcome {
        self.fetch_impl(request, Some(on_body_bytes), None).await
    }

    async fn fetch_cover(&self, request: SiteRequest, max_body_bytes: usize) -> FetchOutcome {
        self.fetch_impl(request, None, Some(max_body_bytes)).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        ReqwestSiteTransport::response_retry_delay(self, retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .generation
    }

    fn generation_status(&self) -> TransportGeneration {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        TransportGeneration {
            generation: state.generation,
            route_start_generation: state.route_start_generation,
            has_session: state.session.is_some(),
        }
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.session_changes.subscribe()
    }

    fn prepare_proxy_route(
        &self,
        settings: &ProxySettings,
        system: &SystemProxySettings,
    ) -> Result<(), EngineError> {
        let resolver = ProxyResolver::new(settings, system)?;
        if self.loopback_only {
            *self
                .prepared_proxy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(PreparedProxy::Unchanged);
            return Ok(());
        }
        let current_resolver = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .network
            .resolver
            .clone();
        let prepared = if current_resolver == resolver {
            PreparedProxy::Unchanged
        } else {
            let socks4_lookup = self
                .socks4_dns
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let network =
                build_network_generation(false, resolver, &self.extra_roots, socks4_lookup)
                    .map_err(|error| {
                        EngineError::new(
                            ErrorCode::ConfigurationError,
                            format!("Could not configure the proxy transport: {error}"),
                        )
                    })?;
            PreparedProxy::Replace(Arc::new(network))
        };
        *self
            .prepared_proxy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prepared);
        Ok(())
    }

    fn apply_proxy_route(&self) -> Option<u64> {
        let prepared = self
            .prepared_proxy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(PreparedProxy::Replace(network)) = prepared else {
            return None;
        };
        let _route_guard = self
            .route_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let new_generation = {
            let mut state = self
                .state
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.network.resolver == network.resolver {
                return None;
            }
            state.generation += 1;
            let generation = state.generation;
            state.route_start_generation = generation;
            state.network = network;
            state.session = None;
            self.rate_limit_gate.clear_deadlines(generation);
            generation
        };
        self.proxy_changes.send_replace(new_generation);
        self.session_changes.send_replace(new_generation);
        Some(new_generation)
    }

    fn connection_probe_interval(&self) -> Duration {
        self.retry.connection_probe_interval
    }

    fn set_hold_gate(&self, hold: watch::Receiver<bool>) {
        self.rate_limit_gate.set_hold(hold);
    }

    fn set_request_limits(&self, max_requests: u32, max_slides_per_job: u32) {
        self.request_slots
            .set_limits(max_requests as usize, max_slides_per_job as usize);
    }

    fn rate_limit_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.rate_limit_gate.subscribe())
    }

    fn rate_limit_waits(&self) -> Vec<RateLimitWaitSnapshot> {
        self.rate_limit_gate.waits()
    }

    fn register_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64, url: &Url) {
        self.rate_limit_gate
            .set_waiter_origin(waiter, request, Some(origin_key(url)));
    }

    fn unregister_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64) {
        self.rate_limit_gate
            .set_waiter_origin(waiter, request, None);
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        if self.check_url(&request.url, false).is_err() {
            return false;
        }
        let route_snapshot = self.route_snapshot();
        let network = &route_snapshot.network;
        let route_generation = route_snapshot.route_generation;
        self.run_on_route(route_generation, async {
            let tracking = current_request_tracking();
            let origin = network.connections.origin(&request.url);
            let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
            let mut slot: Option<RequestSlotPermit> = None;
            if self
                .ensure_slot_and_gate(
                    &request.url,
                    &tracking,
                    &budget,
                    &RequestSide::Check,
                    &mut slot,
                )
                .await
                .is_err()
            {
                return Ok(false);
            }
            let (session, _) = self.session_for_route(route_generation)?;
            let route = network.resolver.route_for(&request.url);
            let builder = match self.build_request(
                network.client_for_route(&route),
                &request.url,
                request.kind,
                session.as_ref(),
            ) {
                Ok(builder) => builder,
                Err(_) => return Ok(false),
            };
            match self
                .send_in_connection_context(&origin, &budget, Duration::ZERO, builder.send(), None)
                .await
                .result
            {
                Ok((response, _)) => {
                    if response.status() == StatusCode::PROXY_AUTHENTICATION_REQUIRED
                        && request.url.scheme() == "http"
                        && matches!(route, ProxyRoute::Proxy(_))
                    {
                        return Ok(false);
                    }
                    if response.status() == StatusCode::TOO_MANY_REQUESTS {
                        let retry_after = parse_retry_after(response.headers());
                        self.note_rate_limit_for_generation(
                            &request.url,
                            retry_after,
                            0,
                            0,
                            route_generation,
                        );
                    }
                    drop(response);
                    Ok(true)
                }
                Err(SendFailure::HeaderTimeout) => Ok(true),
                Err(SendFailure::Request(error)) => {
                    if is_proxy_route_failure(&error, &route, &request.url) {
                        Ok(false)
                    } else {
                        Ok(!error.is_connect())
                    }
                }
            }
        })
        .await
        .unwrap_or(false)
    }
}

impl ReqwestSiteTransport {
    async fn fetch_impl(
        &self,
        request: SiteRequest,
        on_body_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
        cover_max_body_bytes: Option<usize>,
    ) -> FetchOutcome {
        let route = self.route_snapshot();
        let route_generation = route.route_generation;
        let mut generation = route_generation;
        let result = self
            .run_on_route(route_generation, async {
                self.fetch_with_session(
                    &route,
                    &request,
                    SessionSource::Current,
                    RedirectScope::Any,
                    BodyOptions {
                        on_body_bytes,
                        max_body_bytes: cover_max_body_bytes,
                    },
                    &mut generation,
                )
                .await
            })
            .await;
        FetchOutcome { generation, result }
    }
}

/// 응답 실패 자동 재시도의 대기 시간을 무작위로 조금씩 흔든다.
///
/// `retry_index`는 0부터 시작하는 재시도 순번이며 최대 3번의 재시도라 0~2다.
/// 기준값은 첫 지연에서 두 배씩 늘어나고, 매번 80~100% 사이의 무작위 배율을
/// 곱한다. 그래서 앞 재시도보다 항상 더 오래 기다리고, 같은 순번에서도 값이
/// 조금씩 달라진다.
fn jittered_response_retry_delay(initial: Duration, retry_index: usize, random: u64) -> Duration {
    let base = initial.saturating_mul(1u32 << retry_index);
    // 80%에서 100% 사이.
    let percent = 80 + (random % 21) as u32;
    base.mul_f64(f64::from(percent) / 100.0)
}

/// `Retry-After`가 없는 `429` 뒤 대기 시간을 무작위로 조금씩 흔든다.
///
/// 순번 0·1·2·3은 10·20·40·40초 기준에 80~100% 배율을 곱한다. 세 번의 재시도
/// 뒤 마지막 `429`도 다른 요청을 위해 늘어나지 않는 40초 대기를 시작한다.
fn jittered_rate_limit_delay(initial: Duration, retry_index: u32, random: u64) -> Duration {
    let step = retry_index.min(2);
    let base = initial.saturating_mul(1u32 << step);
    let percent = 80 + (random % 21) as u32;
    base.mul_f64(f64::from(percent) / 100.0)
}

/// Shared loopback-host predicate for the smoke override rule in the shell and
/// the transport's request/redirect policy.
pub fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn loopback_refusal(redirected: bool) -> TransportError {
    let detail = if redirected {
        "the loopback-only override refused a redirect outside loopback"
    } else {
        "the loopback-only override refused a request outside loopback"
    };
    TransportError::UnexpectedContent(detail.to_string())
}

fn is_challenge(headers: &HeaderMap) -> bool {
    headers
        .get("cf-mitigated")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("challenge"))
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let retry_at = httpdate::parse_http_date(value).ok()?;
    Some(
        retry_at
            .duration_since(std::time::SystemTime::now())
            .unwrap_or(Duration::ZERO),
    )
}

/// 원인 사슬에서 `std::io::Error`의 종류와 OS 오류 코드를 재귀적으로 모은다.
///
/// Windows에서는 tokio가 `io::Error { kind: Other, error: Os { code: 10053,
/// kind: ConnectionAborted, .. } }`처럼 OS 오류를 한 겹 더 감싼다. 그래서
/// 바깥 `io::Error`의 `kind()`만 보면 `Other`로 보이고, 안쪽의
/// `get_ref()`에 있는 `std::io::Error`를 이어서 봐야 재설정·중단 코드를 알 수
/// 있다. `reqwest::Error::is_connect()`는 `hyper_util`의 연결 오류만 찾으므로,
/// DNS 실패·연결 거부·TLS 핸드셰이크 중 종료를 구분하려면 이 사슬을 봐야 한다.
fn collect_io_facts(
    error: &(dyn std::error::Error + 'static),
    facts: &mut Vec<(ErrorKind, Option<i32>)>,
) {
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        facts.push((io.kind(), io.raw_os_error()));
        if let Some(inner) = io.get_ref() {
            collect_io_facts(inner, facts);
        }
    }
    let mut source = error.source();
    while let Some(next) = source {
        collect_io_facts(next, facts);
        source = next.source();
    }
}

fn io_error_facts(error: &reqwest::Error) -> Vec<(ErrorKind, Option<i32>)> {
    let mut facts = Vec::new();
    collect_io_facts(error, &mut facts);
    facts
}

/// 연결 수립 실패의 분류 규칙. `reqwest::Error`에서 뽑은 사실만 받는 순수
/// 함수라서 단위 테스트로 모든 경계를 고정할 수 있다.
///
/// - 연결 단계(`is_connect`)가 아니면 재시도하지 않는다. 요청을 보낸 뒤의
///   오류(응답 대기 중 시간 초과, 본문 읽기 실패 등)는 여기에 오지 않는다.
/// - DNS 실패와 연결 거부는 즉시 실패다.
/// - 시간 초과와, 재설정·중단·끊긴 파이프·예상치 못한 EOF(TLS 핸드셰이크 중
///   상대가 닫은 경우)만 다시 시도한다.
fn classify_connect_failure(
    is_connect: bool,
    is_dns: bool,
    is_timeout: bool,
    facts: &[(ErrorKind, Option<i32>)],
) -> bool {
    if !is_connect || is_dns {
        return false;
    }
    let connection_refused = facts
        .iter()
        .any(|(kind, code)| *kind == ErrorKind::ConnectionRefused || matches!(*code, Some(10061)));
    if connection_refused {
        return false;
    }
    if is_timeout {
        return true;
    }
    facts.iter().any(|(kind, code)| {
        matches!(
            *kind,
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::UnexpectedEof
                | ErrorKind::BrokenPipe
                | ErrorKind::TimedOut
                | ErrorKind::Interrupted
                | ErrorKind::WouldBlock
        ) || matches!(*code, Some(10053) | Some(10054) | Some(10060))
    })
}

/// 연결 수립 중 일시적인 끊김이나 시간 초과인지 판단한다.
fn is_retryable_connect_failure(error: &reqwest::Error) -> bool {
    classify_connect_failure(
        error.is_connect(),
        error.is_dns(),
        error.is_timeout(),
        &io_error_facts(error),
    )
}

fn is_closed_io_kind(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
            | ErrorKind::BrokenPipe
            | ErrorKind::NotConnected
    )
}

fn io_error_is_closed(error: &std::io::Error) -> bool {
    let mut facts = Vec::new();
    collect_io_facts(error, &mut facts);
    facts
        .iter()
        .any(|(kind, code)| is_closed_io_kind(*kind) || matches!(*code, Some(10053) | Some(10054)))
}

/// 응답 헤더를 받기 전에 연결 자체가 끊긴 오류인지 타입으로 판별한다.
///
/// HTTP/2 스트림 재설정(`RST_STREAM`)은 연결이 살아 있는 채로 그 요청만
/// 거부한 것이므로 여기에 들지 않는다. 시간 초과도 다시 보내지 않는다.
/// HTTP/1.1의 불완전한 메시지와 전송 계층의 연결 종료, 그리고 hyper가 닫힌
/// HTTP/2 연결에서 대기하던 요청을 취소하며 만든 오류만 다시 보내기 대상으로
/// 본다.
fn is_connection_closed_failure(error: &reqwest::Error) -> bool {
    use std::error::Error as _;
    if error.is_timeout() {
        return false;
    }
    let mut source = error.source();
    while let Some(current) = source {
        if let Some(h2_error) = current.downcast_ref::<h2::Error>() {
            if h2_error.is_reset() {
                return false;
            }
            if h2_error.is_go_away() {
                return h2_error.is_remote();
            }
            if let Some(io_error) = h2_error.get_io() {
                return io_error_is_closed(io_error);
            }
            // 위에서 걸러진 Reset·GoAway·Io·User가 아닌데 이유가 있으면 hyper
            // HTTP/2 클라이언트가 동시 스트림 한도 때문에 대기하던 요청을 오류
            // 코드가 있는 GOAWAY에서 `Reason`만으로 끝낸 오류다(hyper 1.13.1
            // `proto::h2::client::ClientTask::poll_dispatch`). 살아 있는 연결의
            // 스트림 재설정은 위 `is_reset`에서 이미 제외된다.
            return h2_error.reason().is_some();
        }
        if let Some(hyper_error) = current.downcast_ref::<hyper::Error>() {
            if hyper_error.is_incomplete_message() {
                return true;
            }
            if hyper_error.is_parse() || hyper_error.is_user() {
                return false;
            }
            // HTTP/2 클라이언트는 동시 스트림 한도 때문에 대기하던 요청을
            // 연결이 닫히거나 `GOAWAY(NO_ERROR)`를 받으면 취소 오류로 끝낸다.
            // 연결 디스패치가 사라졌을 때의 취소도 같은 종류다. 사용자가 요청
            // future를 버리면 여기까지 오지 않고 바로 취소되므로 다시 보내지
            // 않는다.
            if hyper_error.is_canceled() {
                return true;
            }
        } else if let Some(io_error) = current.downcast_ref::<std::io::Error>() {
            if io_error_is_closed(io_error) {
                return true;
            }
        }
        source = current.source();
    }
    false
}

fn map_request_error(error: reqwest::Error) -> TransportError {
    let error = error.without_url();
    if error.is_dns() {
        TransportError::RequestFailed(format!("could not resolve the site host: {error}"))
    } else if error.is_connect() {
        if error.is_timeout() {
            TransportError::RequestFailed(format!("timed out while connecting: {error}"))
        } else {
            TransportError::RequestFailed(format!("could not connect: {error}"))
        }
    } else if error.is_timeout() {
        TransportError::ResponseTimeout(error.to_string())
    } else {
        TransportError::RequestFailed(error.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests;
