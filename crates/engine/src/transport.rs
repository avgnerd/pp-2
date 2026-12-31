//! `reqwest` 기반 **SiteTransport** 구현.
//!
//! 이 모듈은 설정된 사이트 출처(스킴·호스트·포트)를 알고, 메모리 안의
//! **Clearance Session**(쿠키 + WebView2 User-Agent)을 요청에 반영한다. 쿠키는
//! 행을 만들지 않고 직접 `Cookie` 헤더로 만들며, 리다이렉트를 따라갈 때마다
//! 목적지 출처를 다시 비교한다.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::hash::BuildHasher;
use std::io;
use std::io::ErrorKind;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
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

use crate::error::{TransportError, TransportInitError};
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
    /// 요청을 보낼 때 세션과 함께 읽은 세대. 세션이 없으면 0이다.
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

    /// 이 서버의 대기 시각을 `delay` 뒤로 미룬다. 이미 더 늦은 대기가 있으면
    /// 줄이지 않고 그대로 둔다. 너무 큰 값은 여기서 한 번만 제한한다.
    fn extend_deadline(&self, origin: String, delay: Duration) {
        let delay = delay.min(MAX_RATE_LIMIT_DELAY);
        if delay.is_zero() {
            return;
        }
        let now_system = SystemTime::now();
        let now_instant = Instant::now();
        let instant = now_instant + delay;
        let resume_at = now_system + delay;
        let mut state = self.lock_state();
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
    /// 설치 전에는 0이다. 이전 세대로 보낸 요청이 늦게 받은 챌린지를 지금 세션과
    /// 구분하는 데 쓴다.
    fn session_generation(&self) -> u64;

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

/// 설치된 세션과 그 세대. 세션을 바꿀 때 세대도 함께 바꾸고, 요청은 둘을 함께
/// 읽어 그 요청에 실제로 쓴 세션의 세대를 안다.
#[derive(Default)]
struct SessionState {
    session: Option<ClearanceSession>,
    generation: u64,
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

/// `reqwest`와 `rustls`(`ring`)를 쓰는 운영용 [`SiteTransport`].
///
/// 확인을 통과한 [`ClearanceSession`]을 메모리에만 두고 쿠키 항아리는 쓰지
/// 않는다. 요청마다 자기 URL과 모든 리다이렉트 홉의 URL이 설정된 사이트
/// 출처와 같은지 새로 판단한 뒤에만 `Cookie`를 붙인다. 세션은
/// [`Self::verify_session`]으로 확인을 통과한 값만 [`Self::install_session`]으로
/// 설치할 수 있다.
pub struct ReqwestSiteTransport {
    client: reqwest::Client,
    site_origin: SiteOrigin,
    loopback_only: bool,
    retry: RetryPolicy,
    read_timeout: Duration,
    session: RwLock<SessionState>,
    /// 세대가 바뀔 때마다 새 값을 보낸다.
    session_changes: watch::Sender<u64>,
    /// 호스트마다 하나씩 두는 연결 수립 조정자.
    connections: ConnectionCoordinator,
    /// 표지 전용 연결 수립 조정자. Slide와 같은 호스트라도 연결 차례와 재시도
    /// 예산을 다운로드와 나누지 않는다.
    cover_connections: ConnectionCoordinator,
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
        let mut builder = reqwest::Client::builder()
            .user_agent(APP_USER_AGENT)
            // 응답 제한은 헤더 마감과 본문 읽기에서 따로 건다. 클라이언트의
            // `read_timeout`은 `send()`부터 재서 연결 차례·수립 시간까지 포함한다.
            // 리다이렉트는 직접 따라가며 홉마다 출처를 다시 검사한다.
            .redirect(reqwest::redirect::Policy::none())
            // 연결 제한과 차례는 커넥터 층 안에서만 건다. 클라이언트의
            // `connect_timeout`은 차례를 기다리는 시간까지 재므로 쓰지 않는다.
            .connector_layer(ConnectionTurnLayer);
        if loopback_only {
            // Loopback fixtures are local; inherited environment/system proxies
            // must never divert them.
            builder = builder.no_proxy();
        }
        for certificate in extra_roots {
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder
            .build()
            .map_err(|error| TransportInitError(error.without_url().to_string()))?;
        let (session_changes, _) = watch::channel(0);
        Ok(Self {
            client,
            site_origin,
            loopback_only,
            retry,
            read_timeout,
            session: RwLock::new(SessionState::default()),
            session_changes,
            connections: ConnectionCoordinator::default(),
            cover_connections: ConnectionCoordinator::default(),
            rate_limit_gate: RateLimitGate::new(),
            request_slots: RequestSlots::new(
                DEFAULT_MAX_CONCURRENT_REQUESTS as usize,
                DEFAULT_MAX_CONCURRENT_SLIDES_PER_JOB as usize,
            ),
        })
    }

    /// 설치된 세션과 세대를 한 잠금 안에서 함께 읽는다.
    fn session_snapshot(&self) -> (Option<ClearanceSession>, u64) {
        let state = self
            .session
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.session.clone(), state.generation)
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
        let request = SiteRequest::document(verify_url.clone());
        let waited_for_rate_limit = Arc::new(AtomicBool::new(false));
        let verification = async {
            let tracking = RequestTracking {
                rate_limit_waited: Some(Arc::clone(&waited_for_rate_limit)),
                ..RequestTracking::default()
            };
            with_request_tracking(tracking, async {
                let mut generation = 0;
                self.fetch_with_session(
                    &request,
                    SessionSource::Fixed(&session),
                    RedirectScope::SiteOriginOnly,
                    BodyOptions {
                        on_body_bytes: None,
                        max_body_bytes: None,
                    },
                    &self.connections,
                    &mut generation,
                )
                .await?;
                Ok(VerifiedSession {
                    session,
                    origin: self.site_origin.clone(),
                })
            })
            .await
        };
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
                .session
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let mut builder = self
            .client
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
    /// 429를 받은 서버의 대기 시각만 기록한다. 응답 본문을 다 읽기 전 연결이
    /// 끊긴 경우와 리다이렉트 처리 실패는 여기서 바로 끝난다.
    async fn fetch_with_session(
        &self,
        request: &SiteRequest,
        session_source: SessionSource<'_>,
        redirects: RedirectScope,
        body: BodyOptions<'_>,
        connections: &ConnectionCoordinator,
        generation: &mut u64,
    ) -> Result<SiteResponse, TransportError> {
        const MAX_REDIRECTS: usize = 10;
        let tracking = current_request_tracking();
        let side = if body.max_body_bytes.is_some() {
            RequestSide::Cover
        } else {
            request_side_from_tracking(&tracking)
        };
        let mut slot: Option<RequestSlotPermit> = None;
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
                .send_with_retry(&url, request.kind, session_source, &mut send, generation)
                .await?;
            let status = response.status();
            let headers = response.headers().clone();
            // 429에 챌린지가 함께 오면 챌린지로 분류하되, 응답을 보낸 서버의
            // 대기는 다른 429와 똑같이 기록한다.
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = parse_retry_after(&headers);
                self.note_rate_limit(
                    &url,
                    retry_after,
                    tracking.rate_limit_response_index,
                    tracking.response_retry_index,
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
    fn note_rate_limit(
        &self,
        url: &Url,
        retry_after: Option<Duration>,
        rate_limit_index: u32,
        response_retry_index: usize,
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
        self.rate_limit_gate.extend_deadline(origin, delay);
    }

    /// 요청을 보내고, 연결 수립 중 끊김·시간 초과만 예산 안에서 다시 시도한다.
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
    /// 첫 전송과 연결 재시도는 보내기 전에 `ensure_slot_and_gate`로 앱 전체
    /// 요청 자리를 얻고 서버별 `429` 대기와 보류를 확인한다. 연결을 맺는 중과
    /// 연결 재시도 사이의 간격에는 자리를 들고 있을 수 있고, `429`·보류를
    /// 기다리는 동안에는 자리를 놓는다. 재시도 루프는 이 future 안에서 돈다.
    /// 호출자가 future를 버리면 진행 중인 연결 시도와 `sleep`이 함께 즉시
    /// 취소되고 들고 있던 자리도 놓인다.
    async fn send_with_retry(
        &self,
        url: &Url,
        kind: ResourceKind,
        session_source: SessionSource<'_>,
        send: &mut SendState<'_>,
        generation: &mut u64,
    ) -> Result<(reqwest::Response, TokioInstant), TransportError> {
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
                SessionSource::Current => self.session_snapshot(),
                SessionSource::Fixed(session) => (Some(session.clone()), self.session_generation()),
            };
            let request = self.build_request(url, kind, session.as_ref())?;
            *generation = sent_generation;
            match self
                .send_in_connection_context(
                    &origin,
                    &budget,
                    retry_delay,
                    request.send(),
                    send.tracking.first_request.clone(),
                )
                .await
            {
                Ok(response) => return Ok(response),
                Err(SendFailure::HeaderTimeout) => {
                    return Err(TransportError::ResponseTimeout(format!(
                        "timed out while waiting for response headers after {:?}",
                        self.read_timeout
                    )));
                }
                Err(SendFailure::Request(error)) if is_retryable_connect_failure(&error) => {
                    let current = budget
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone()
                        .expect("a retryable connect failure must come from the connector layer");
                    if Instant::now() >= current.deadline {
                        return Err(TransportError::ConnectionResetExhausted);
                    }
                    retry_delay = self.retry.interval;
                }
                Err(SendFailure::Request(error)) => return Err(map_request_error(error)),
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
    ) -> Result<(reqwest::Response, TokioInstant), SendFailure> {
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
        let result = wait_for_headers(deadlines, CONNECTION_CONTEXT.scope(context, send)).await;
        result.map(|response| (response, header.sent_at()))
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

/// `send()`가 응답 헤더를 받을 때까지 기다리되, 연결 문맥이 정한 마감을
/// 넘기면 [`SendFailure::HeaderTimeout`]으로 끝낸다.
async fn wait_for_headers<F>(
    mut deadlines: watch::Receiver<Option<Instant>>,
    send: F,
) -> Result<reqwest::Response, SendFailure>
where
    F: Future<Output = Result<reqwest::Response, reqwest::Error>>,
{
    tokio::pin!(send);
    loop {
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
/// 알아채 마감을 건다.
struct HeaderDeadline {
    read_timeout: Duration,
    deadline: watch::Sender<Option<Instant>>,
    detached: AtomicBool,
    /// 이 전송 시도가 서버로 나간 시각. 나간 때를 정확히 알 수 없으면
    /// 이 전송 시도를 시작한 때로 둔다.
    sent_at: StdMutex<TokioInstant>,
}

impl HeaderDeadline {
    fn new(read_timeout: Duration) -> Arc<Self> {
        let (deadline, _) = watch::channel(Some(Instant::now() + read_timeout));
        Arc::new(Self {
            read_timeout,
            deadline,
            detached: AtomicBool::new(false),
            sent_at: StdMutex::new(TokioInstant::now()),
        })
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

    /// 커넥터가 새 연결을 만들기 시작했다. 연결이 준비될 때까지 응답 제한을 푼다.
    fn connecting(&self) {
        if !self.detached.load(Ordering::SeqCst) && self.deadline.borrow().is_some() {
            self.deadline.send_replace(None);
        }
    }

    /// 새 연결이 준비됐다. 지금부터 응답 헤더에 `read_timeout` 전체를 준다.
    fn connected(&self) {
        if !self.detached.load(Ordering::SeqCst) {
            self.deadline
                .send_replace(Some(Instant::now() + self.read_timeout));
            self.record_sent(TokioInstant::now());
        }
    }

    /// 커넥터가 불렸지만 풀의 연결이 먼저 준비되어 요청이 그 연결로 나간다.
    fn detached(&self) {
        if !self.detached.swap(true, Ordering::SeqCst) {
            self.deadline
                .send_replace(Some(Instant::now() + self.read_timeout));
            self.record_sent(TokioInstant::now());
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

/// 커넥터 호출 future. 폴링될 때마다 아직 `send()`를 부른 태스크 안인지
/// 확인한다. 풀 체크아웃 경합에서 이기면 hyper-util이 커넥터 호출을 별도
/// 태스크로 넘기므로 task-local이 사라진 것으로 그 경로를 알아챈다.
struct ConnectorCall<F> {
    inner: Pin<Box<F>>,
    header: Option<Arc<HeaderDeadline>>,
}

impl<F: Future> Future for ConnectorCall<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(header) = &self.header {
            let in_send_task = CONNECTION_CONTEXT
                .try_with(|current| Arc::ptr_eq(&current.header, header))
                .unwrap_or(false);
            if in_send_task {
                header.connecting();
            } else {
                header.detached();
            }
        }
        self.inner.as_mut().poll(cx)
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
                    origin.finish_budget(&current);
                    header.connected();
                    Ok(response)
                }
                Ok(Err(error)) => Err(error),
                Err(_elapsed) => Err(connection_timed_out().into()),
            }
        };
        Box::pin(ConnectorCall {
            inner: Box::pin(work),
            header,
        })
    }
}

/// 연결을 시작하지 않았거나 시도 제한을 넘긴 경우의 연결 시간 초과.
fn connection_timed_out() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "the connection attempt timed out")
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
        self.session
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .generation
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.session_changes.subscribe()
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
        let tracking = current_request_tracking();
        let origin = self.connections.origin(&request.url);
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
            return false;
        }
        let (session, _) = self.session_snapshot();
        let builder = match self.build_request(&request.url, request.kind, session.as_ref()) {
            Ok(builder) => builder,
            Err(_) => return false,
        };
        match self
            .send_in_connection_context(&origin, &budget, Duration::ZERO, builder.send(), None)
            .await
        {
            Ok((response, _)) => {
                if response.status() == StatusCode::TOO_MANY_REQUESTS {
                    let retry_after = parse_retry_after(response.headers());
                    self.note_rate_limit(&request.url, retry_after, 0, 0);
                }
                drop(response);
                true
            }
            Err(SendFailure::HeaderTimeout) => true,
            Err(SendFailure::Request(error)) => !error.is_connect(),
        }
    }
}

impl ReqwestSiteTransport {
    async fn fetch_impl(
        &self,
        request: SiteRequest,
        on_body_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
        cover_max_body_bytes: Option<usize>,
    ) -> FetchOutcome {
        let connections = if cover_max_body_bytes.is_some() {
            &self.cover_connections
        } else {
            &self.connections
        };
        let mut generation = 0;
        let result = self
            .fetch_with_session(
                &request,
                SessionSource::Current,
                RedirectScope::Any,
                BodyOptions {
                    on_body_bytes,
                    max_body_bytes: cover_max_body_bytes,
                },
                connections,
                &mut generation,
            )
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
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    #[test]
    fn default_retry_policy_keeps_attempt_timeout_well_below_the_budget() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.budget, Duration::from_secs(60));
        assert_eq!(policy.attempt_timeout, Duration::from_secs(10));
        assert_eq!(policy.interval, Duration::from_millis(400));
        assert_eq!(policy.verification_timeout, Duration::from_secs(90));
        assert_eq!(policy.response_retry_initial_delay, Duration::from_secs(1));
        assert_eq!(
            policy.rate_limit_retry_initial_delay,
            Duration::from_secs(10)
        );
        assert_eq!(policy.connection_probe_interval, Duration::from_secs(15));
        assert_eq!(
            RetryPolicy::new(
                Duration::from_secs(60),
                Duration::from_millis(400),
                Duration::from_secs(10)
            ),
            policy,
            "the three-argument constructor keeps the 90-second verification timeout"
        );
        assert!(
            policy.attempt_timeout * 2 <= policy.budget,
            "한 번의 연결 시도 제한은 예산보다 충분히 짧아야 한다"
        );
    }

    #[test]
    fn response_retry_delays_grow_and_stay_within_their_jittered_bounds() {
        let initial = Duration::from_millis(100);
        let mut previous = Duration::ZERO;
        for retry_index in 0..3 {
            let base = initial.saturating_mul(1u32 << retry_index as u32);
            let low = base.mul_f64(0.8);
            let mut seen = std::collections::HashSet::new();
            for seed in 0..64u64 {
                let delay = jittered_response_retry_delay(initial, retry_index, seed);
                assert!(
                    delay >= low && delay <= base,
                    "retry {retry_index} seed {seed}: {delay:?} not in [{low:?}, {base:?}]"
                );
                assert!(
                    delay > previous,
                    "each retry must wait longer than the last"
                );
                seen.insert(delay);
            }
            assert!(
                seen.len() > 1,
                "jitter must vary the delay between retries at index {retry_index}"
            );
            previous = base;
        }
        assert_eq!(
            jittered_response_retry_delay(Duration::ZERO, 0, 7),
            Duration::ZERO
        );
    }

    #[test]
    fn invalid_retry_policies_are_rejected() {
        let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
        let zero_budget = RetryPolicy::new(Duration::ZERO, Duration::ZERO, Duration::from_secs(1));
        assert!(ReqwestSiteTransport::with_policy(
            origin.clone(),
            Duration::from_secs(1),
            zero_budget
        )
        .is_err());
        let zero_attempt = RetryPolicy::new(Duration::from_secs(1), Duration::ZERO, Duration::ZERO);
        assert!(ReqwestSiteTransport::with_policy(
            origin.clone(),
            Duration::from_secs(1),
            zero_attempt
        )
        .is_err());
        let zero_verification = RetryPolicy {
            verification_timeout: Duration::ZERO,
            ..RetryPolicy::new(
                Duration::from_secs(1),
                Duration::ZERO,
                Duration::from_secs(1),
            )
        };
        assert!(
            ReqwestSiteTransport::with_policy(
                origin.clone(),
                Duration::from_secs(1),
                zero_verification
            )
            .is_err(),
            "a zero verification timeout must be rejected"
        );
        let zero_probe_interval = RetryPolicy {
            connection_probe_interval: Duration::ZERO,
            ..RetryPolicy::new(
                Duration::from_secs(1),
                Duration::ZERO,
                Duration::from_secs(1),
            )
        };
        assert!(
            ReqwestSiteTransport::with_policy(origin, Duration::from_secs(1), zero_probe_interval)
                .is_err(),
            "a zero connection probe interval must be rejected"
        );
    }

    #[test]
    fn oversized_retry_policy_durations_are_rejected_without_panicking() {
        let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
        let base = RetryPolicy::new(
            Duration::from_secs(1),
            Duration::from_millis(1),
            Duration::from_secs(1),
        );
        let cases = [
            (
                "budget",
                RetryPolicy {
                    budget: Duration::MAX,
                    ..base
                },
            ),
            (
                "interval",
                RetryPolicy {
                    interval: Duration::MAX,
                    ..base
                },
            ),
            (
                "attempt_timeout",
                RetryPolicy {
                    attempt_timeout: Duration::MAX,
                    ..base
                },
            ),
            (
                "verification_timeout",
                RetryPolicy {
                    verification_timeout: Duration::MAX,
                    ..base
                },
            ),
            (
                "response_retry_initial_delay",
                RetryPolicy {
                    response_retry_initial_delay: Duration::MAX,
                    ..base
                },
            ),
            (
                "rate_limit_retry_initial_delay",
                RetryPolicy {
                    rate_limit_retry_initial_delay: Duration::MAX,
                    ..base
                },
            ),
            (
                "connection_probe_interval",
                RetryPolicy {
                    connection_probe_interval: Duration::MAX,
                    ..base
                },
            ),
        ];
        for (field, policy) in cases {
            let error =
                ReqwestSiteTransport::with_policy(origin.clone(), Duration::from_secs(1), policy)
                    .err()
                    .unwrap_or_else(|| {
                        panic!("{field} of Duration::MAX must be rejected as TransportInitError")
                    });
            assert!(
                error.0.contains(field),
                "the init error should name the rejected field {field}: {}",
                error.0
            );
        }
    }

    #[test]
    fn a_zero_retry_interval_is_still_allowed() {
        let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
        let policy = RetryPolicy::new(
            Duration::from_secs(1),
            Duration::ZERO,
            Duration::from_secs(1),
        );
        assert!(
            ReqwestSiteTransport::with_policy(origin, Duration::from_secs(1), policy).is_ok(),
            "a zero interval means retry immediately and stays valid"
        );
    }

    #[test]
    fn connect_failure_classification_matches_the_contract() {
        // 연결 거부와 DNS 실패는 즉시 실패다.
        assert!(!classify_connect_failure(
            true,
            false,
            false,
            &[(ErrorKind::ConnectionRefused, None)]
        ));
        assert!(!classify_connect_failure(
            true,
            false,
            false,
            &[(ErrorKind::Other, Some(10061))]
        ));
        assert!(!classify_connect_failure(true, true, false, &[]));
        assert!(!classify_connect_failure(true, true, true, &[]));

        // 연결 수립 중 시간 초과는 재시도한다.
        assert!(classify_connect_failure(true, false, true, &[]));

        // 재설정·중단·TLS 도중 종료(EOF)는 재시도한다. Windows는 OS 오류를
        // kind=Other 안에 감싸므로 OS 코드도 본다.
        for (kind, code) in [
            (ErrorKind::ConnectionReset, None),
            (ErrorKind::ConnectionAborted, None),
            (ErrorKind::UnexpectedEof, None),
            (ErrorKind::BrokenPipe, None),
            (ErrorKind::Other, Some(10053)),
            (ErrorKind::Other, Some(10054)),
        ] {
            assert!(
                classify_connect_failure(true, false, false, &[(kind, code)]),
                "{kind:?}/{code:?} must be retryable"
            );
        }

        // 일시적이지 않은 연결 단계 오류(예: 인증서 검증 실패)와 요청을 보낸
        // 뒤의 오류는 재시도하지 않는다.
        assert!(!classify_connect_failure(
            true,
            false,
            false,
            &[(ErrorKind::InvalidData, None)]
        ));
        assert!(!classify_connect_failure(true, false, false, &[]));
        assert!(!classify_connect_failure(
            false,
            false,
            true,
            &[(ErrorKind::TimedOut, None)]
        ));
    }

    /// 테스트 때마다 로컬 루트 CA와 127.0.0.1용 서버 leaf 인증서·개인키를
    /// 메모리에서 만든다. 실제 사이트나 신뢰 저장소와는 무관하며, CA DER은 이
    /// 테스트의 전송에만 추가 루트로 넣고 개인키는 서버에만 쓴다.
    #[allow(deprecated)] // ring은 Windows에서 NASM 없이 쓰는 선택한 제공자다.
    fn local_tls_material() -> (Vec<u8>, TlsAcceptor) {
        ensure_rustls_provider();
        let ca_key = KeyPair::generate().expect("generate local test CA key");
        let mut ca_params =
            CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list is valid");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
        ];
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "HentaiPaw local test CA");
        let ca_cert = ca_params
            .self_signed(&ca_key)
            .expect("self-sign local test CA");
        let root_der = ca_cert.der().to_vec();
        let issuer = Issuer::new(ca_params, ca_key);

        let server_key = KeyPair::generate().expect("generate local test server key");
        let mut server_params = CertificateParams::new(vec!["127.0.0.1".to_string()])
            .expect("127.0.0.1 is a valid server SAN");
        server_params
            .distinguished_name
            .push(DnType::CommonName, "127.0.0.1");
        server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        server_params.use_authority_key_identifier_extension = true;
        let server_cert = server_params
            .signed_by(&server_key, &issuer)
            .expect("sign local test server certificate");

        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(server_key.serialize_der()),
        );
        let mut config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![server_cert.der().clone()], key)
            .expect("valid local TLS server certificate");
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        (root_der, TlsAcceptor::from(Arc::new(config)))
    }

    struct TlsTestServer {
        port: u16,
        root_der: Vec<u8>,
        accepts: Arc<AtomicUsize>,
        task: JoinHandle<()>,
    }

    impl Drop for TlsTestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// 로컬 TLS 서버. `fail_first`개의 첫 TCP 연결은 TLS 핸드셰이크 전에
    /// 끊고, 그 다음 연결부터 정상적으로 HTTP 200 `cleared`를 돌려준다.
    async fn start_tls_server(fail_first: usize) -> TlsTestServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind TLS test server");
        let port = listener.local_addr().expect("TLS address").port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let (root_der, acceptor) = local_tls_material();
        let task = {
            let accepts = Arc::clone(&accepts);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        if connection <= fail_first {
                            drop(stream);
                            return;
                        }
                        let Ok(mut tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match tls.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        let _ = tls
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ncleared",
                            )
                            .await;
                        let _ = tls.flush().await;
                        let _ = tls.shutdown().await;
                    });
                }
            })
        };
        TlsTestServer {
            port,
            root_der,
            accepts,
            task,
        }
    }

    fn tls_url(port: u16) -> Url {
        Url::parse(&format!("https://127.0.0.1:{port}/verify")).expect("valid TLS URL")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tls_handshake_cuts_are_retried_and_a_later_attempt_can_succeed() {
        let server = start_tls_server(2).await;
        let url = tls_url(server.port);
        let origin = SiteOrigin::from_url(&url).expect("valid origin");
        let root =
            reqwest::Certificate::from_der(&server.root_der).expect("valid local root certificate");
        let transport = ReqwestSiteTransport::with_policy_and_extra_roots(
            origin,
            Duration::from_secs(2),
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(500),
            ),
            vec![root],
        )
        .expect("build transport with local test root");

        let response = tokio::time::timeout(Duration::from_secs(6), async {
            transport.fetch(SiteRequest::document(url)).await.result
        })
        .await
        .expect("TLS retry must not hang")
        .expect("a later TLS attempt succeeds");
        assert_eq!(response.bytes, b"cleared");
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            3,
            "two cut TLS handshakes are retried in order before the third succeeds"
        );
    }

    // -----------------------------------------------------------------
    // 호스트별 연결 차례·공유 예산·호스트 독립·연결 확인
    // -----------------------------------------------------------------

    pub(crate) struct ScriptedTlsServer {
        pub(crate) port: u16,
        root_der: Vec<u8>,
        pub(crate) accepts: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
        reused: Arc<AtomicUsize>,
        arrivals: Arc<StdMutex<Vec<(String, Instant)>>>,
        task: JoinHandle<()>,
    }

    impl Drop for ScriptedTlsServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// 로컬 TLS 서버. `fail_first`개의 첫 연결은 `fail_delay`를 기다렸다가
    /// TLS 핸드셰이크 전에 끊는다(동시 연결 시도를 관찰하려고 일부러 늦춘다).
    /// 그 뒤 연결은 `handshake_delay` 뒤에 핸드셰이크를 하고, `/slow` 요청에만
    /// `slow_delay`를 기다렸다가 200 `cleared`를 돌려주고 연결을 닫는다
    /// (`Connection: close`).
    async fn start_scripted_tls_server(
        fail_first: usize,
        fail_delay: Duration,
        slow_delay: Duration,
    ) -> ScriptedTlsServer {
        start_scripted_tls_server_with_handshake_delay(
            fail_first,
            fail_delay,
            slow_delay,
            Duration::ZERO,
        )
        .await
    }

    async fn start_scripted_tls_server_with_handshake_delay(
        fail_first: usize,
        fail_delay: Duration,
        slow_delay: Duration,
        handshake_delay: Duration,
    ) -> ScriptedTlsServer {
        start_scripted_tls_server_with_failure_pattern(
            fail_first,
            &[],
            fail_delay,
            slow_delay,
            handshake_delay,
        )
        .await
    }

    /// 지정한 연결 번호에서 핸드셰이크 전에 끊는 로컬 TLS 서버. 연결 번호는
    /// 서버가 받아들인 순서대로 1부터 센다.
    pub(crate) async fn start_scripted_tls_server_failing_connections(
        fail_connections: &[usize],
        fail_delay: Duration,
        slow_delay: Duration,
        handshake_delay: Duration,
    ) -> ScriptedTlsServer {
        start_scripted_tls_server_with_failure_pattern(
            0,
            fail_connections,
            fail_delay,
            slow_delay,
            handshake_delay,
        )
        .await
    }

    async fn start_scripted_tls_server_with_failure_pattern(
        fail_first: usize,
        extra_failures: &[usize],
        fail_delay: Duration,
        slow_delay: Duration,
        handshake_delay: Duration,
    ) -> ScriptedTlsServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind scripted TLS server");
        let port = listener.local_addr().expect("TLS address").port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let reused = Arc::new(AtomicUsize::new(0));
        let arrivals = Arc::new(StdMutex::new(Vec::new()));
        let extra_failures = Arc::new(extra_failures.to_vec());
        let (root_der, acceptor) = local_tls_material();
        let task = {
            let accepts = Arc::clone(&accepts);
            let active = Arc::clone(&active);
            let max_active = Arc::clone(&max_active);
            let arrivals = Arc::clone(&arrivals);
            let extra_failures = Arc::clone(&extra_failures);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                    let acceptor = acceptor.clone();
                    let active = Arc::clone(&active);
                    let max_active = Arc::clone(&max_active);
                    let arrivals = Arc::clone(&arrivals);
                    let extra_failures = Arc::clone(&extra_failures);
                    tokio::spawn(async move {
                        let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_active.fetch_max(now_active, Ordering::SeqCst);
                        if connection <= fail_first || extra_failures.contains(&connection) {
                            tokio::time::sleep(fail_delay).await;
                            active.fetch_sub(1, Ordering::SeqCst);
                            drop(stream);
                            return;
                        }
                        if !handshake_delay.is_zero() {
                            tokio::time::sleep(handshake_delay).await;
                        }
                        let Ok(mut tls) = acceptor.accept(stream).await else {
                            active.fetch_sub(1, Ordering::SeqCst);
                            return;
                        };
                        active.fetch_sub(1, Ordering::SeqCst);
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match tls.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        let path = String::from_utf8_lossy(&buffer)
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/")
                            .to_string();
                        arrivals
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push((path, Instant::now()));
                        if String::from_utf8_lossy(&buffer).contains(" /slow ") {
                            tokio::time::sleep(slow_delay).await;
                        }
                        let _ = tls
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ncleared",
                            )
                            .await;
                        let _ = tls.flush().await;
                        let _ = tls.shutdown().await;
                    });
                }
            })
        };
        ScriptedTlsServer {
            port,
            root_der,
            accepts,
            max_active,
            reused,
            arrivals,
            task,
        }
    }

    impl ScriptedTlsServer {
        pub(crate) fn arrivals(&self) -> Vec<(String, Instant)> {
            self.arrivals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    /// 체크아웃 경합 시험용 TLS 서버. `handshake_delay` 뒤 핸드셰이크를 하고,
    /// `/keep` 요청에는 `slow_delay` 뒤 연결을 유지한 채 응답해 다음 요청을
    /// 받는다. `/stall` 요청에는 답하지 않는다.
    async fn start_pooled_race_tls_server(
        handshake_delay: Duration,
        slow_delay: Duration,
    ) -> ScriptedTlsServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind pooled race TLS server");
        let port = listener.local_addr().expect("TLS address").port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let reused = Arc::new(AtomicUsize::new(0));
        let arrivals = Arc::new(StdMutex::new(Vec::new()));
        let (root_der, acceptor) = local_tls_material();
        let task = {
            let accepts = Arc::clone(&accepts);
            let reused = Arc::clone(&reused);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    accepts.fetch_add(1, Ordering::SeqCst);
                    let acceptor = acceptor.clone();
                    let reused = Arc::clone(&reused);
                    tokio::spawn(async move {
                        tokio::time::sleep(handshake_delay).await;
                        let Ok(mut tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        let mut served = 0usize;
                        loop {
                            let mut buffer = Vec::new();
                            let mut chunk = [0u8; 1024];
                            loop {
                                match tls.read(&mut chunk).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(read) => {
                                        buffer.extend_from_slice(&chunk[..read]);
                                        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                }
                            }
                            served += 1;
                            if served > 1 {
                                reused.fetch_add(1, Ordering::SeqCst);
                            }
                            if String::from_utf8_lossy(&buffer).contains(" /stall ") {
                                tokio::time::sleep(Duration::from_secs(30)).await;
                                return;
                            }
                            tokio::time::sleep(slow_delay).await;
                            if tls
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ncleared")
                                .await
                                .is_err()
                            {
                                return;
                            }
                            let _ = tls.flush().await;
                        }
                    });
                }
            })
        };
        ScriptedTlsServer {
            port,
            root_der,
            accepts,
            max_active,
            reused,
            arrivals,
            task,
        }
    }

    pub(crate) fn scripted_tls_transport(
        server: &ScriptedTlsServer,
        retry: RetryPolicy,
    ) -> ReqwestSiteTransport {
        scripted_tls_transport_with_read_timeout(server, Duration::from_secs(3), retry)
    }

    fn scripted_tls_transport_with_read_timeout(
        server: &ScriptedTlsServer,
        read_timeout: Duration,
        retry: RetryPolicy,
    ) -> ReqwestSiteTransport {
        let url = tls_url(server.port);
        let origin = SiteOrigin::from_url(&url).expect("valid origin");
        let root =
            reqwest::Certificate::from_der(&server.root_der).expect("valid local root certificate");
        ReqwestSiteTransport::with_policy_and_extra_roots(origin, read_timeout, retry, vec![root])
            .expect("build transport with local test root")
    }

    /// 호스트마다 연결 수립은 한 번에 하나만 한다(계약 12). 쓸 수 있는 연결이
    /// 없으면 요청 하나가 먼저 연결을 만들고 나머지는 그 뒤에 나간다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn connection_establishment_is_single_flight_per_host() {
        let server = start_scripted_tls_server(2, Duration::from_millis(30), Duration::ZERO).await;
        let transport = scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_secs(2),
                Duration::from_millis(10),
                Duration::from_millis(300),
            ),
        );
        let url = tls_url(server.port);
        let (a, b, c, d) = tokio::join!(
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
        );
        for response in [a, b, c, d] {
            let response = response.result.expect("every request eventually connects");
            assert_eq!(response.bytes, b"cleared");
        }
        assert_eq!(
            server.max_active.load(Ordering::SeqCst),
            1,
            "같은 호스트로 TLS 핸드셰이크가 동시에 두 개 진행되면 안 된다"
        );
        assert!(
            server.accepts.load(Ordering::SeqCst) >= 6,
            "실패한 연결 시도 두 번과 성공 연결들"
        );
    }

    /// 기다리던 요청은 같은 예산을 함께 쓰고, 예산이 다 되면 함께 실패한다(계약 12).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn waiting_requests_share_one_connection_budget_and_fail_together() {
        let server = start_scripted_tls_server(100_000, Duration::ZERO, Duration::ZERO).await;
        let transport = scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_millis(250),
                Duration::from_millis(10),
                Duration::from_millis(80),
            ),
        );
        let url = tls_url(server.port);
        let started = Instant::now();
        let (a, b, c) = tokio::join!(
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
        );
        let elapsed = started.elapsed();
        for result in [a, b, c] {
            assert!(matches!(
                result.result,
                Err(TransportError::ConnectionResetExhausted)
            ));
        }
        assert!(
            elapsed >= Duration::from_millis(200),
            "예산을 다 쓰기 전에는 실패하지 않는다: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(900),
            "세 요청이 각자 예산을 쓰지 않고 함께 실패한다: {elapsed:?}"
        );
        let accepts = server.accepts.load(Ordering::SeqCst);
        assert!(
            accepts <= 45,
            "기다리던 요청은 같은 예산 하나만 함께 쓴다: accepts={accepts}"
        );
        assert_eq!(server.max_active.load(Ordering::SeqCst), 1);
    }

    /// 차례를 기다리는 요청도 예산에 먼저 합류해, 예산을 다 쓴 요청과 함께
    /// 실패한다(계약 12). 합류를 turn 뒤로 미루면 새 예산으로 다시 시도한다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_request_waiting_for_the_turn_shares_the_exhausted_budget() {
        // TLS 핸드셰이크에 답하지 않아 각 시도가 attempt_timeout에서 끝나는 서버.
        let server =
            start_scripted_tls_server(100_000, Duration::from_secs(60), Duration::ZERO).await;
        let retry = RetryPolicy::new(
            Duration::from_millis(2600),
            Duration::from_millis(100),
            Duration::from_millis(1500),
        );
        let transport = scripted_tls_transport(&server, retry);
        let url = tls_url(server.port);
        let started = Instant::now();
        let a = async {
            let result = transport.fetch(SiteRequest::document(url.clone())).await;
            (result, started.elapsed())
        };
        let c = async {
            let wait_deadline = Instant::now() + Duration::from_secs(10);
            while server.accepts.load(Ordering::SeqCst) < 2 {
                assert!(
                    Instant::now() < wait_deadline,
                    "A must reach its last connection attempt: accepts={}",
                    server.accepts.load(Ordering::SeqCst)
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let result = transport.fetch(SiteRequest::document(url.clone())).await;
            (result, started.elapsed())
        };
        let ((a_result, a_elapsed), (c_result, c_elapsed)) = tokio::join!(a, c);
        assert!(
            matches!(
                a_result.result,
                Err(TransportError::ConnectionResetExhausted)
            ),
            "A must exhaust the connection budget: {:?}",
            a_result.result
        );
        assert!(
            matches!(
                c_result.result,
                Err(TransportError::ConnectionResetExhausted)
            ),
            "C must fail together on A's budget, not start a new one: {:?}",
            c_result.result
        );
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            2,
            "C waited for the turn and must not start a fresh budget with new connections: A={a_elapsed:?} C={c_elapsed:?}"
        );
        assert!(
            c_elapsed < a_elapsed + Duration::from_millis(1300),
            "C must end with A's budget, not another full budget later: A={a_elapsed:?} C={c_elapsed:?}"
        );
    }

    /// 호스트가 다르면 서로 기다리지 않는다(계약 12).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failing_host_does_not_delay_another_host() {
        let failing =
            start_scripted_tls_server(100_000, Duration::from_millis(20), Duration::ZERO).await;
        let healthy = start_scripted_tls_server(0, Duration::ZERO, Duration::ZERO).await;
        let retry = RetryPolicy::new(
            Duration::from_millis(1200),
            Duration::from_millis(20),
            Duration::from_millis(200),
        );
        let failing_url = tls_url(failing.port);
        let healthy_url = tls_url(healthy.port);
        let origin = SiteOrigin::from_url(&failing_url).expect("valid origin");
        let roots = [&failing.root_der, &healthy.root_der]
            .into_iter()
            .map(|der| reqwest::Certificate::from_der(der).expect("valid local root certificate"))
            .collect();
        // 두 호스트를 같은 전송 객체로 시험해야 호스트별 조정이 실제로 검증된다.
        let transport = ReqwestSiteTransport::with_policy_and_extra_roots(
            origin,
            Duration::from_secs(3),
            retry,
            roots,
        )
        .expect("build one transport trusting both local roots");

        let started = Instant::now();
        let (healthy_result, failing_result) = tokio::join!(
            async {
                let healthy_started = Instant::now();
                let result = transport
                    .fetch(SiteRequest::document(healthy_url))
                    .await
                    .result;
                (result, healthy_started.elapsed())
            },
            transport.fetch(SiteRequest::document(failing_url)),
        );
        let total = started.elapsed();
        let (healthy_result, healthy_elapsed) = healthy_result;
        let failing_result = failing_result.result;
        assert_eq!(
            healthy_result.expect("the healthy host is reachable").bytes,
            b"cleared"
        );
        assert!(
            healthy_elapsed < Duration::from_millis(500),
            "다른 호스트의 예산을 기다리지 않는다: {healthy_elapsed:?}"
        );
        assert!(
            matches!(
                failing_result,
                Err(TransportError::ConnectionResetExhausted)
            ),
            "실패한 호스트는 자기 예산을 다 쓴다"
        );
        assert!(
            total >= Duration::from_millis(900),
            "실패한 호스트의 예산 소진과 겹쳐서 진행된다: {total:?}"
        );
        assert_eq!(healthy.accepts.load(Ordering::SeqCst), 1);
        assert!(failing.accepts.load(Ordering::SeqCst) >= 3);
    }

    /// 연결 확인 요청은 예산을 쓰지 않고 한 번만 시도하며, 응답을 받으면 연결된
    /// 것이다. 확인 뒤 일반 요청은 새 연결로 이어진다(계약 10).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn probe_checks_one_connection_without_spending_the_budget() {
        let healthy = start_scripted_tls_server(0, Duration::ZERO, Duration::ZERO).await;
        let healthy_transport = scripted_tls_transport(
            &healthy,
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(200),
            ),
        );
        let healthy_url = tls_url(healthy.port);
        assert!(
            healthy_transport
                .probe(SiteRequest::document(healthy_url.clone()))
                .await,
            "연결되면 응답 내용과 관계없이 참이다"
        );
        assert_eq!(healthy.accepts.load(Ordering::SeqCst), 1);
        let response = healthy_transport
            .fetch(SiteRequest::document(healthy_url))
            .await
            .result
            .expect("a normal request still connects after a probe");
        assert_eq!(response.bytes, b"cleared");

        let failing = start_scripted_tls_server(100_000, Duration::ZERO, Duration::ZERO).await;
        let failing_transport = scripted_tls_transport(
            &failing,
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(200),
            ),
        );
        let started = Instant::now();
        assert!(
            !failing_transport
                .probe(SiteRequest::document(tls_url(failing.port)))
                .await
        );
        assert_eq!(
            failing.accepts.load(Ordering::SeqCst),
            1,
            "확인은 연결 예산 루프를 돌지 않고 한 번만 시도한다"
        );
        assert!(started.elapsed() < Duration::from_millis(500));

        let slow = start_scripted_tls_server(0, Duration::ZERO, Duration::from_millis(400)).await;
        let slow_transport = scripted_tls_transport_with_read_timeout(
            &slow,
            Duration::from_millis(100),
            RetryPolicy::new(
                Duration::from_secs(2),
                Duration::from_millis(20),
                Duration::from_millis(500),
            ),
        );
        let slow_url =
            Url::parse(&format!("https://127.0.0.1:{}/slow", slow.port)).expect("slow URL");
        let started = Instant::now();
        assert!(
            slow_transport.probe(SiteRequest::document(slow_url)).await,
            "연결된 뒤 응답 헤더가 늦어도 연결 확인은 참이다"
        );
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "probe는 응답을 기다리다 읽기 제한에서 끝나야 한다: {:?}",
            started.elapsed()
        );
    }

    /// 응답이 느린 요청 하나가 같은 호스트의 다른 요청이 자기 연결을 만드는 것을
    /// 막지 않는다. 연결 제한 시간을 넘기도록 실패를 보고하지 않으면 연결은 이미
    /// 맺어졌다고 본다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_slow_response_does_not_block_another_request_from_connecting() {
        let server = start_scripted_tls_server(0, Duration::ZERO, Duration::from_millis(700)).await;
        let transport = scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(10),
                Duration::from_millis(120),
            ),
        );
        let slow_url =
            Url::parse(&format!("https://127.0.0.1:{}/slow", server.port)).expect("slow URL");
        let fast_url =
            Url::parse(&format!("https://127.0.0.1:{}/fast", server.port)).expect("fast URL");

        let (slow, fast) = tokio::join!(
            async {
                let started = Instant::now();
                let result = transport
                    .fetch(SiteRequest::document(slow_url))
                    .await
                    .result;
                (result, started.elapsed())
            },
            async {
                // 느린 요청이 먼저 연결을 만들고 응답을 기다리는 동안 도착한다.
                tokio::time::sleep(Duration::from_millis(40)).await;
                let started = Instant::now();
                let result = transport
                    .fetch(SiteRequest::document(fast_url))
                    .await
                    .result;
                (result, started.elapsed())
            },
        );
        let (slow_result, slow_elapsed) = slow;
        let (fast_result, fast_elapsed) = fast;
        assert_eq!(
            slow_result.expect("the slow request completes").bytes,
            b"cleared"
        );
        assert_eq!(
            fast_result.expect("the fast request completes").bytes,
            b"cleared"
        );
        assert!(
            slow_elapsed >= Duration::from_millis(650),
            "느린 응답은 실제로 기다린다: {slow_elapsed:?}"
        );
        assert!(
            fast_elapsed < Duration::from_millis(450),
            "느린 응답이 다른 요청의 연결 수립을 막지 않는다: {fast_elapsed:?}"
        );
        assert_eq!(server.max_active.load(Ordering::SeqCst), 1);
    }

    /// 연결 수립에 쓴 시간은 응답 헤더 제한에 들지 않는다. 연결이 거의
    /// `read_timeout`만큼 걸려도 헤더를 기다릴 `read_timeout` 전체가 남는다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connection_establishment_time_is_not_counted_against_response_headers() {
        let handshake = Duration::from_millis(700);
        let slow = Duration::from_millis(700);
        let read_timeout = Duration::from_millis(1000);
        let server =
            start_scripted_tls_server_with_handshake_delay(0, Duration::ZERO, slow, handshake)
                .await;
        let transport = scripted_tls_transport_with_read_timeout(
            &server,
            read_timeout,
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(1500),
            ),
        );
        let url = Url::parse(&format!("https://127.0.0.1:{}/slow", server.port)).expect("slow URL");
        let started = Instant::now();
        let order = crate::request_slots::FirstRequestOrder::new();
        let ticket = order.register();
        let follower = order.register();
        let (released_tx, mut released_rx) = tokio::sync::oneshot::channel();
        let watcher = tokio::spawn(async move {
            follower.wait_turn().await;
            let _ = released_tx.send(Instant::now());
        });
        let tracking = RequestTracking {
            first_request: Some(Arc::clone(&ticket)),
            ..RequestTracking::default()
        };
        let fetch = tokio::spawn(async move {
            let result =
                with_request_tracking(tracking, transport.fetch(SiteRequest::document(url)))
                    .await
                    .result;
            ticket.release();
            result
        });
        while server.accepts.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut released_rx)
                .await
                .is_err(),
            "the next first request must wait while the previous request is still connecting"
        );
        let response = fetch
            .await
            .expect("join request")
            .expect("connection establishment must not shorten the header wait");
        assert_eq!(response.bytes, b"cleared");
        tokio::time::timeout(Duration::from_secs(1), released_rx)
            .await
            .expect("the next first request is released after the connection is ready")
            .expect("the first-request release is recorded");
        assert!(
            started.elapsed() >= handshake + slow,
            "the request really spent that long connecting and waiting for headers: {:?}",
            started.elapsed()
        );
        watcher.await.expect("join first-request release watcher");
    }

    /// 커넥터가 새 연결을 시작했지만 그사이 풀의 연결이 준비되어 요청이 그
    /// 연결로 나가면, 응답 헤더 제한은 그 연결로 보낸 때부터 `read_timeout`이다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_pooled_connection_that_wins_the_checkout_race_keeps_the_header_timeout() {
        let handshake = Duration::from_millis(1200);
        let slow = Duration::from_millis(200);
        let read_timeout = Duration::from_millis(500);
        let server = start_pooled_race_tls_server(handshake, slow).await;
        let transport = scripted_tls_transport_with_read_timeout(
            &server,
            read_timeout,
            RetryPolicy::new(
                Duration::from_secs(4),
                Duration::from_millis(50),
                Duration::from_millis(2500),
            ),
        );
        let keep_url =
            Url::parse(&format!("https://127.0.0.1:{}/keep", server.port)).expect("keep URL");
        let stall_url =
            Url::parse(&format!("https://127.0.0.1:{}/stall", server.port)).expect("stall URL");
        let order = crate::request_slots::FirstRequestOrder::new();
        let raced_ticket = order.register();
        let follower_ticket = order.register();
        let (released_tx, released_rx) = tokio::sync::oneshot::channel();
        let watcher = tokio::spawn(async move {
            follower_ticket.wait_turn().await;
            let _ = released_tx.send(Instant::now());
        });
        let first = async {
            transport
                .fetch(SiteRequest::document(keep_url.clone()))
                .await
                .result
        };
        let competing = async {
            while server.accepts.load(Ordering::SeqCst) < 1 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            transport
                .fetch(SiteRequest::document(keep_url.clone()))
                .await
                .result
        };
        let raced = async {
            let wait_deadline = Instant::now() + Duration::from_secs(10);
            while server.accepts.load(Ordering::SeqCst) < 2 {
                assert!(
                    Instant::now() < wait_deadline,
                    "the competing request must take the connection turn: accepts={}",
                    server.accepts.load(Ordering::SeqCst)
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let tracking = RequestTracking {
                first_request: Some(Arc::clone(&raced_ticket)),
                ..RequestTracking::default()
            };
            let result = with_request_tracking(
                tracking,
                transport.fetch(SiteRequest::document(stall_url.clone())),
            )
            .await
            .result;
            let finished = Instant::now();
            raced_ticket.release();
            (result, finished)
        };
        let (first_result, competing_result, (raced_result, raced_finished)) =
            tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(first, competing, raced)
            })
            .await
            .expect("the checkout race must finish");
        let released_at = tokio::time::timeout(Duration::from_secs(2), released_rx)
            .await
            .expect("the first-request follower must be released")
            .expect("the first-request release is recorded");
        watcher.await.expect("join first-request release watcher");
        assert_eq!(
            first_result.expect("the first request completes").bytes,
            b"cleared"
        );
        assert_eq!(
            competing_result
                .expect("the competing request completes")
                .bytes,
            b"cleared"
        );
        assert!(
            server.reused.load(Ordering::SeqCst) >= 1,
            "the raced request must go out on the pooled connection"
        );
        assert!(
            matches!(raced_result, Err(TransportError::ResponseTimeout(_))),
            "the request served by the pooled connection must keep its header timeout: {raced_result:?}"
        );
        assert!(
            raced_finished.saturating_duration_since(released_at) >= Duration::from_millis(150),
            "the pool-served request must release its first-request turn before its response timeout: released={released_at:?}, finished={raced_finished:?}"
        );
    }

    async fn first_request_arrivals_through_cut_handshakes(
        kind: ResourceKind,
    ) -> Vec<(String, Instant)> {
        let server = start_scripted_tls_server(2, Duration::from_millis(20), Duration::ZERO).await;
        let transport = Arc::new(scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(120),
                Duration::from_millis(500),
            ),
        ));
        let url = |path: &str| {
            Url::parse(&format!("https://127.0.0.1:{}{path}", server.port))
                .expect("valid local request URL")
        };
        let request = |url: Url| match kind {
            ResourceKind::Document => SiteRequest::document(url),
            ResourceKind::Slide => SiteRequest::slide(url),
        };
        let order = crate::request_slots::FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front_tracking = RequestTracking {
            first_request: Some(Arc::clone(&front_ticket)),
            ..RequestTracking::default()
        };
        let follower_tracking = RequestTracking {
            first_request: Some(Arc::clone(&follower_ticket)),
            ..RequestTracking::default()
        };
        let front_transport = Arc::clone(&transport);
        let front_request = request(url("/front"));
        let front = tokio::spawn(async move {
            let result =
                with_request_tracking(front_tracking, front_transport.fetch(front_request)).await;
            front_ticket.release();
            result
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while server.accepts.load(Ordering::SeqCst) < 1 {
            assert!(
                Instant::now() < deadline,
                "{kind:?} front request never attempted its first connection"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let follower_transport = Arc::clone(&transport);
        let follower_request = request(url("/follow"));
        let follower = tokio::spawn(async move {
            let result = with_request_tracking(
                follower_tracking,
                follower_transport.fetch(follower_request),
            )
            .await;
            follower_ticket.release();
            result
        });
        let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
            let front_result = front.await.expect("join front request");
            let follower_result = follower.await.expect("join follower request");
            (front_result, follower_result)
        })
        .await
        .expect("first requests must finish after the connection retries");
        for result in [front_result, follower_result] {
            assert_eq!(
                result
                    .result
                    .expect("a later connection attempt succeeds")
                    .bytes,
                b"cleared"
            );
        }
        server.arrivals()
    }

    /// 앞 첫 요청이 연결을 다시 맺는 동안(시도 사이 간격 포함) 차례를 쥐어,
    /// 같은 서버로 가는 뒤 첫 요청이 먼저 나가지 않는다(계약 8·10).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn first_request_turn_stays_held_while_the_front_request_reconnects() {
        for kind in [ResourceKind::Document, ResourceKind::Slide] {
            let arrivals = first_request_arrivals_through_cut_handshakes(kind).await;
            let paths: Vec<&str> = arrivals.iter().map(|(path, _)| path.as_str()).collect();
            assert_eq!(
                paths,
                vec!["/front", "/follow"],
                "the front {kind:?} request must reach the server before the follower: {arrivals:?}"
            );
        }
    }

    /// 차례를 쥔 첫 요청이 연결 예산을 다 써서 최종 실패하면 뒤 요청이 나간다.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_finally_failed_first_request_releases_the_turn() {
        let server = start_scripted_tls_server(1, Duration::from_millis(10), Duration::ZERO).await;
        let transport = Arc::new(scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_millis(50),
                Duration::from_millis(200),
                Duration::from_millis(500),
            ),
        ));
        let url = |path: &str| {
            Url::parse(&format!("https://127.0.0.1:{}{path}", server.port))
                .expect("valid local request URL")
        };
        let order = crate::request_slots::FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front_tracking = RequestTracking {
            first_request: Some(Arc::clone(&front_ticket)),
            ..RequestTracking::default()
        };
        let follower_tracking = RequestTracking {
            first_request: Some(Arc::clone(&follower_ticket)),
            ..RequestTracking::default()
        };
        let front_transport = Arc::clone(&transport);
        let front_request = SiteRequest::document(url("/front"));
        let front = tokio::spawn(async move {
            let result =
                with_request_tracking(front_tracking, front_transport.fetch(front_request)).await;
            front_ticket.release();
            result
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while server.accepts.load(Ordering::SeqCst) < 1 {
            assert!(
                Instant::now() < deadline,
                "the front request never attempted its first connection"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let follower_transport = Arc::clone(&transport);
        let follower_request = SiteRequest::document(url("/follow"));
        let follower = tokio::spawn(async move {
            let result = with_request_tracking(
                follower_tracking,
                follower_transport.fetch(follower_request),
            )
            .await;
            follower_ticket.release();
            result
        });
        let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
            let front_result = front.await.expect("join front request");
            let follower_result = follower.await.expect("join follower request");
            (front_result, follower_result)
        })
        .await
        .expect("the follower must not stay blocked after the front request fails");
        assert!(
            matches!(
                front_result.result,
                Err(TransportError::ConnectionResetExhausted)
            ),
            "the front request must exhaust its connection budget: {:?}",
            front_result.result
        );
        assert_eq!(
            follower_result
                .result
                .expect("the follower starts a new connection after the front fails")
                .bytes,
            b"cleared"
        );
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            2,
            "the follower must connect only after the front request's final failure"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_certificate_failure_during_connect_is_not_retried() {
        let server = start_tls_server(0).await;
        let url = tls_url(server.port);
        let origin = SiteOrigin::from_url(&url).expect("valid origin");
        let transport = ReqwestSiteTransport::with_policy(
            origin,
            Duration::from_secs(2),
            RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(500),
            ),
        )
        .expect("build transport without the local root");

        let started = Instant::now();
        let error = tokio::time::timeout(Duration::from_secs(6), async {
            transport.fetch(SiteRequest::document(url)).await.result
        })
        .await
        .expect("certificate failure must not hang")
        .expect_err("an untrusted local certificate must be rejected");
        assert!(
            matches!(error, TransportError::RequestFailed(_)),
            "non-transient connect failure must be RequestFailed, got {error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "certificate failure must not spend the retry budget; took {:?}",
            started.elapsed()
        );
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            1,
            "a certificate failure during connect must not be retried"
        );
    }

    /// 연결이 시도 제한 직전에 끊겨도 두 요청은 같은 예산을 함께 쓰고 예산 안에서
    /// 함께 실패한다. 기다리던 요청이 마감을 새로 만들지 않는다(계약 12).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_share_the_budget_when_connections_are_cut_before_the_attempt_timeout() {
        let server =
            start_scripted_tls_server(100_000, Duration::from_millis(140), Duration::ZERO).await;
        let transport = scripted_tls_transport(
            &server,
            RetryPolicy::new(
                Duration::from_millis(600),
                Duration::from_millis(110),
                Duration::from_millis(200),
            ),
        );
        let url = tls_url(server.port);
        let started = Instant::now();
        let (first, second) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                transport.fetch(SiteRequest::document(url.clone())),
                transport.fetch(SiteRequest::document(url.clone())),
            )
        })
        .await
        .expect("두 요청이 공유 예산 안에서 함께 끝나야 한다");
        let elapsed = started.elapsed();
        for result in [first, second] {
            assert!(
                matches!(result.result, Err(TransportError::ConnectionResetExhausted)),
                "both requests must fail with the exhausted shared budget: {result:?}"
            );
        }
        assert!(
            elapsed >= Duration::from_millis(500),
            "예산을 다 쓰기 전에는 실패하지 않는다: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "두 요청이 연결 차례를 지키며 예산 안에서 끝난다: {elapsed:?}"
        );
        assert_eq!(
            server.max_active.load(Ordering::SeqCst),
            1,
            "연결 수립이 동시에 두 개 진행되면 안 된다"
        );
        assert!(server.accepts.load(Ordering::SeqCst) >= 2);
    }

    /// verify_session과 probe가 같은 호스트에서 동시에 연결을 시도해도 차례를
    /// 지켜 한 번에 하나만 연결한다. 차례를 `read_timeout`보다 오래 기다린
    /// probe는 연결에 실패하면 `false`다(계약 10·12).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn probe_and_session_verification_share_the_host_connection_turn() {
        let server =
            start_scripted_tls_server(100_000, Duration::from_millis(200), Duration::ZERO).await;
        let read_timeout = Duration::from_millis(100);
        let transport = scripted_tls_transport_with_read_timeout(
            &server,
            read_timeout,
            RetryPolicy::new(
                Duration::from_millis(600),
                Duration::from_millis(20),
                Duration::from_millis(300),
            ),
        );
        let url = tls_url(server.port);
        let candidate = ClearanceSession::new(
            [("cf_clearance", "candidate")],
            "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
        );
        let (verification, (probe, probe_elapsed)) =
            tokio::time::timeout(Duration::from_secs(4), async {
                tokio::join!(transport.verify_session(candidate, &url), async {
                    let started = Instant::now();
                    let result = transport.probe(SiteRequest::document(url.clone())).await;
                    (result, started.elapsed())
                },)
            })
            .await
            .expect("probe와 세션 확인이 연결 차례를 기다리다 멈추면 안 된다");
        assert!(
            verification.is_err(),
            "the handshake keeps failing until the budget is exhausted"
        );
        assert!(
            probe_elapsed > read_timeout,
            "probe must wait past read_timeout for the connection turn: {probe_elapsed:?}"
        );
        assert!(!probe, "the probe cannot connect either");
        assert_eq!(
            server.max_active.load(Ordering::SeqCst),
            1,
            "probe와 verify_session의 연결 시도가 겹치면 안 된다"
        );
        assert!(server.accepts.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn default_rate_limit_backoffs_are_ten_twenty_forty_with_jitter() {
        let initial = RetryPolicy::default().rate_limit_retry_initial_delay;
        assert_eq!(initial, Duration::from_secs(10));
        let expectations = [(0u32, 8u64, 10u64), (1, 16, 20), (2, 32, 40), (3, 32, 40)];
        for (index, low_secs, high_secs) in expectations {
            let low = Duration::from_secs(low_secs);
            let high = Duration::from_secs(high_secs);
            let mut seen = std::collections::HashSet::new();
            for seed in 0..64u64 {
                let delay = jittered_rate_limit_delay(initial, index, seed);
                assert!(
                    delay >= low && delay <= high,
                    "rate limit retry {index} seed {seed}: {delay:?} not in [{low:?}, {high:?}]"
                );
                seen.insert(delay);
            }
            assert!(seen.len() > 1, "jitter must vary at {index}");
        }
        assert_eq!(
            jittered_rate_limit_delay(Duration::ZERO, 3, 9),
            Duration::ZERO
        );
    }

    fn rate_gate_transport(
        response_initial: Duration,
        rate_initial: Duration,
    ) -> ReqwestSiteTransport {
        let origin =
            SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").expect("valid URL"))
                .expect("valid origin");
        ReqwestSiteTransport::with_policy(
            origin,
            Duration::from_secs(1),
            RetryPolicy {
                response_retry_initial_delay: response_initial,
                rate_limit_retry_initial_delay: rate_initial,
                ..RetryPolicy::default()
            },
        )
        .expect("valid test transport")
    }

    fn gate_remaining(transport: &ReqwestSiteTransport, url: &Url) -> Option<Duration> {
        transport
            .rate_limit_gate
            .deadline_for(&origin_key(url))
            .map(|deadline| deadline.instant.saturating_duration_since(Instant::now()))
    }

    #[test]
    fn a_job_wait_stays_while_another_request_of_the_same_job_is_still_waiting() {
        let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
        let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
        transport.note_rate_limit(&url, Some(Duration::from_millis(300)), 0, 0);
        let waiter = RateLimitWaiter::Job("job".to_string());

        transport.register_rate_limit_waiter(&waiter, 1, &url);
        transport.register_rate_limit_waiter(&waiter, 1, &url);
        transport.register_rate_limit_waiter(&waiter, 2, &url);
        transport.unregister_rate_limit_waiter(&waiter, 1);

        let waits = transport.rate_limit_waits();
        assert_eq!(
            waits.len(),
            1,
            "one request leaving must keep the job wait while another request still waits: {waits:?}"
        );
        assert_eq!(waits[0].waiter, waiter);

        transport.unregister_rate_limit_waiter(&waiter, 2);
        assert!(
            transport.rate_limit_waits().is_empty(),
            "the job wait ends when its last request leaves"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_job_wait_keeps_the_latest_resume_and_stays_asleep_across_two_servers() {
        struct PollCounter<F> {
            inner: Pin<Box<F>>,
            polls: Arc<AtomicUsize>,
        }

        impl<F: Future> Future for PollCounter<F> {
            type Output = F::Output;

            fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                let this = self.get_mut();
                this.polls.fetch_add(1, Ordering::SeqCst);
                this.inner.as_mut().poll(cx)
            }
        }

        let short_url = Url::parse("https://short.example/articles/1").expect("valid short URL");
        let long_url = Url::parse("https://long.example/articles/1").expect("valid long URL");
        let transport = Arc::new(rate_gate_transport(
            Duration::from_millis(10),
            Duration::from_secs(10),
        ));
        let started = SystemTime::now();
        transport.note_rate_limit(&short_url, Some(Duration::from_millis(100)), 0, 0);
        transport.note_rate_limit(&long_url, Some(Duration::from_millis(600)), 0, 0);
        let short_tracking = RequestTracking {
            waiter: Some(RateLimitWaiter::Job("job".to_string())),
            waiter_request: 1,
            ..RequestTracking::default()
        };
        let long_tracking = RequestTracking {
            waiter: Some(RateLimitWaiter::Job("job".to_string())),
            waiter_request: 2,
            ..RequestTracking::default()
        };
        let short_polls = Arc::new(AtomicUsize::new(0));
        let long_polls = Arc::new(AtomicUsize::new(0));
        let short_task = {
            let transport = Arc::clone(&transport);
            let tracking = short_tracking;
            let url = short_url.clone();
            let polls = Arc::clone(&short_polls);
            tokio::spawn(async move {
                let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
                let mut slot = None;
                let counted = PollCounter {
                    inner: Box::pin(transport.wait_for_gate(
                        &url,
                        &tracking,
                        &RequestSide::Check,
                        &budget,
                        &mut slot,
                    )),
                    polls,
                };
                counted.await
            })
        };
        let long_task = {
            let transport = Arc::clone(&transport);
            let tracking = long_tracking;
            let url = long_url.clone();
            let polls = Arc::clone(&long_polls);
            tokio::spawn(async move {
                let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
                let mut slot = None;
                let counted = PollCounter {
                    inner: Box::pin(transport.wait_for_gate(
                        &url,
                        &tracking,
                        &RequestSide::Check,
                        &budget,
                        &mut slot,
                    )),
                    polls,
                };
                counted.await
            })
        };

        let deadline = Instant::now() + Duration::from_secs(2);
        while short_polls.load(Ordering::SeqCst) == 0 || long_polls.load(Ordering::SeqCst) == 0 {
            assert!(
                Instant::now() < deadline,
                "both requests of the job must start waiting"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let waits = transport.rate_limit_waits();
        assert_eq!(
            waits.len(),
            1,
            "the snapshot must have one entry for the job: {waits:?}"
        );
        let long_resume = waits[0].resume_at;
        let offset = long_resume
            .duration_since(started)
            .expect("resume time is after the test start");
        assert!(
            offset >= Duration::from_millis(550) && offset <= Duration::from_millis(650),
            "the job's resume time must be the later server wait (about 600ms): {offset:?}"
        );
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let waits = transport.rate_limit_waits();
            assert_eq!(waits.len(), 1, "the job wait must not alternate: {waits:?}");
            assert_eq!(
                waits[0].resume_at, long_resume,
                "a shorter server wait must not move the job's resume time earlier"
            );
        }

        let short_result = tokio::time::timeout(Duration::from_secs(2), short_task)
            .await
            .expect("the short wait must finish")
            .expect("join short wait");
        short_result.expect("short wait completes");
        let waits = transport.rate_limit_waits();
        assert_eq!(
            waits.len(),
            1,
            "the job wait must stay after the shorter request resumes: {waits:?}"
        );
        assert_eq!(waits[0].resume_at, long_resume);

        let long_result = tokio::time::timeout(Duration::from_secs(2), long_task)
            .await
            .expect("the long wait must finish")
            .expect("join long wait");
        long_result.expect("long wait completes");
        let polls = long_polls.load(Ordering::SeqCst);
        assert!(
            polls <= 20,
            "waiting on two servers must not wake the other request repeatedly: polls={polls}"
        );
        assert!(
            transport.rate_limit_waits().is_empty(),
            "the job wait ends when both requests are done"
        );
    }

    #[test]
    fn long_retry_after_is_honored_never_shortened_and_huge_values_do_not_panic() {
        let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
        let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
        transport.note_rate_limit(&url, Some(Duration::from_secs(61)), 0, 0);
        let remaining = gate_remaining(&transport, &url).expect("deadline");
        assert!(
            remaining >= Duration::from_secs(60) && remaining <= Duration::from_secs(62),
            "Retry-After over 60 seconds must be honored: {remaining:?}"
        );
        transport.note_rate_limit(&url, Some(Duration::from_secs(1)), 0, 1);
        let extended = gate_remaining(&transport, &url).expect("deadline");
        assert!(
            extended + Duration::from_millis(50) >= remaining,
            "a later 429 must not shorten the server wait: {remaining:?} -> {extended:?}"
        );

        let huge = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
        huge.note_rate_limit(&url, Some(Duration::from_secs(u64::MAX)), 0, 0);
        let remaining = gate_remaining(&huge, &url).expect("deadline");
        assert!(
            remaining > Duration::from_secs(60) && remaining <= MAX_RATE_LIMIT_DELAY,
            "an extreme Retry-After must be capped once, not dropped: {remaining:?}"
        );

        let short = rate_gate_transport(Duration::from_millis(200), Duration::from_millis(10));
        short.note_rate_limit(&url, Some(Duration::ZERO), 0, 0);
        let remaining = gate_remaining(&short, &url).expect("deadline");
        assert!(
            remaining >= Duration::from_millis(150) && remaining <= Duration::from_millis(210),
            "Retry-After: 0 keeps the response retry backoff: {remaining:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wait_for_gate_yields_after_a_cleared_hold_and_wakes_for_a_new_hold() {
        struct PollCounter<F> {
            inner: Pin<Box<F>>,
            polls: Arc<AtomicUsize>,
        }

        impl<F: Future> Future for PollCounter<F> {
            type Output = F::Output;

            fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                let this = self.get_mut();
                this.polls.fetch_add(1, Ordering::SeqCst);
                this.inner.as_mut().poll(cx)
            }
        }

        let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
        let tracking = RequestTracking {
            waiter: Some(RateLimitWaiter::Job("job".to_string())),
            hold_gated: true,
            ..RequestTracking::default()
        };

        let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
        let (hold_tx, hold_rx) = watch::channel(false);
        transport.rate_limit_gate.set_hold(hold_rx);
        hold_tx.send_replace(true);
        hold_tx.send_replace(false);
        transport.note_rate_limit(&url, Some(Duration::from_millis(60)), 0, 0);
        let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
        let mut slot = None;
        let polls = Arc::new(AtomicUsize::new(0));
        let started = Instant::now();
        let counted = PollCounter {
            inner: Box::pin(transport.wait_for_gate(
                &url,
                &tracking,
                &RequestSide::Check,
                &budget,
                &mut slot,
            )),
            polls: Arc::clone(&polls),
        };
        counted.await.expect("rate-limit wait completes");
        let elapsed = started.elapsed();
        let polls = polls.load(Ordering::SeqCst);
        assert!(
            elapsed >= Duration::from_millis(45),
            "the gate must honor the deadline: {elapsed:?}"
        );
        assert!(
            polls <= 20,
            "a cleared hold must not make wait_for_gate wake repeatedly: polls={polls}, elapsed={elapsed:?}"
        );

        let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
        let (hold_tx, hold_rx) = watch::channel(false);
        transport.rate_limit_gate.set_hold(hold_rx);
        hold_tx.send_replace(true);
        hold_tx.send_replace(false);
        transport.note_rate_limit(&url, Some(Duration::from_secs(61)), 0, 0);
        let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
        let mut slot = None;
        let wake_tx = hold_tx.clone();
        let wait =
            transport.wait_for_gate(&url, &tracking, &RequestSide::Check, &budget, &mut slot);
        let wake = async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            wake_tx.send_replace(true);
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(wait, wake) })
                .await
                .expect("a new hold must wake the rate-limit wait promptly");
        assert!(matches!(result, Err(TransportError::HoldBlocked)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connection_retries_wait_for_server_rate_limit_without_spending_budget() {
        let server =
            start_scripted_tls_server(100_000, Duration::from_millis(10), Duration::ZERO).await;
        let transport = Arc::new(scripted_tls_transport(
            &server,
            RetryPolicy {
                budget: Duration::from_millis(400),
                interval: Duration::from_millis(60),
                attempt_timeout: Duration::from_millis(200),
                response_retry_initial_delay: Duration::from_millis(10),
                rate_limit_retry_initial_delay: Duration::from_millis(10),
                ..RetryPolicy::default()
            },
        ));
        let url = tls_url(server.port);
        let fetch_transport = Arc::clone(&transport);
        let fetch_url = url.clone();
        let started = Instant::now();
        let task = tokio::spawn(async move {
            fetch_transport
                .fetch(SiteRequest::document(fetch_url))
                .await
                .result
        });
        let setup_deadline = Instant::now() + Duration::from_secs(3);
        while server.accepts.load(Ordering::SeqCst) < 2 {
            assert!(
                Instant::now() < setup_deadline,
                "connection retries never started"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        transport.note_rate_limit(&url, Some(Duration::from_millis(600)), 0, 0);
        // 진행 중이던 시도가 끝나고 대기로 들어갈 시간을 준 뒤 기준을 잡는다.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let paused = server.accepts.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(220)).await;
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            paused,
            "connection retries must not start while the server is rate-limited"
        );
        let resume_deadline = Instant::now() + Duration::from_secs(2);
        while server.accepts.load(Ordering::SeqCst) == paused {
            assert!(
                Instant::now() < resume_deadline,
                "connection retries did not resume after the rate-limit wait"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let result = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("connection retries must finish")
            .expect("join fetch");
        assert!(matches!(
            result,
            Err(TransportError::ConnectionResetExhausted)
        ));
        assert!(
            started.elapsed() >= Duration::from_millis(850),
            "the rate-limit wait must not consume the connection budget: {:?}",
            started.elapsed()
        );
    }

    struct OrderedHttpServer {
        base: Url,
        arrivals: Arc<StdMutex<Vec<String>>>,
        gates: Arc<StdMutex<HashMap<String, tokio::sync::oneshot::Receiver<()>>>>,
        task: JoinHandle<()>,
    }

    impl Drop for OrderedHttpServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl OrderedHttpServer {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind ordered test server");
            let addr = listener.local_addr().expect("ordered server address");
            let arrivals = Arc::new(StdMutex::new(Vec::new()));
            let gates = Arc::new(StdMutex::new(HashMap::new()));
            let task = {
                let arrivals = Arc::clone(&arrivals);
                let gates = Arc::clone(&gates);
                tokio::spawn(async move {
                    loop {
                        let Ok((mut stream, _)) = listener.accept().await else {
                            break;
                        };
                        let arrivals = Arc::clone(&arrivals);
                        let gates = Arc::clone(&gates);
                        tokio::spawn(async move {
                            let mut buffer = Vec::new();
                            let mut chunk = [0u8; 1024];
                            loop {
                                match stream.read(&mut chunk).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(read) => {
                                        buffer.extend_from_slice(&chunk[..read]);
                                        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                            break;
                                        }
                                    }
                                }
                            }
                            let head = String::from_utf8_lossy(&buffer);
                            let path = head
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            arrivals
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push(path.clone());
                            let gate = gates
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .remove(&path);
                            if let Some(gate) = gate {
                                let _ = gate.await;
                            }
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                                )
                                .await;
                            let _ = stream.flush().await;
                            let _ = stream.shutdown().await;
                        });
                    }
                })
            };
            Self {
                base: Url::parse(&format!("http://127.0.0.1:{}/", addr.port()))
                    .expect("valid ordered server URL"),
                arrivals,
                gates,
                task,
            }
        }

        fn hold(&self, path: &str) -> tokio::sync::oneshot::Sender<()> {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            self.gates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(path.to_string(), receiver);
            sender
        }

        fn url(&self, path: &str) -> Url {
            self.base.join(path).expect("valid ordered server path")
        }

        fn arrivals(&self) -> Vec<String> {
            self.arrivals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    /// 동작 3: 자리가 모자랄 때 쪽끼리 번갈아 쓰고, 같은 쪽(작업 하나)의
    /// 요청은 기다리기 시작한 순서대로 나간다.
    #[tokio::test(flavor = "current_thread")]
    async fn request_slots_alternate_between_sides_and_keep_order_within_one_job() {
        let server = OrderedHttpServer::start().await;
        let origin = SiteOrigin::from_url(&server.base).expect("ordered server origin");
        let transport =
            Arc::new(ReqwestSiteTransport::loopback_only(origin).expect("loopback transport"));
        let mut gates = Vec::new();
        let mut hold_tasks = Vec::new();
        for index in 0..8 {
            let path = format!("/hold/{index}");
            gates.push(server.hold(&path));
            let transport = Arc::clone(&transport);
            let url = server.url(&path);
            hold_tasks.push(tokio::spawn(async move {
                transport.fetch(SiteRequest::document(url)).await
            }));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while server.arrivals().len() < 8 {
            assert!(
                Instant::now() < deadline,
                "held requests never reached the server"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let mut queued = Vec::new();
        for index in 1..=3u64 {
            let tracking = RequestTracking {
                waiter: Some(RateLimitWaiter::Job("job-a".to_string())),
                hold_gated: true,
                ..RequestTracking::default()
            };
            let transport = Arc::clone(&transport);
            let url = server.url(&format!("/job/{index}"));
            queued.push(tokio::spawn(async move {
                with_request_tracking(tracking, transport.fetch(SiteRequest::document(url))).await
            }));
            tokio::task::yield_now().await;
        }
        let listing_tracking = RequestTracking {
            waiter: Some(RateLimitWaiter::Listing("listing-1".to_string())),
            hold_gated: true,
            ..RequestTracking::default()
        };
        let listing_transport = Arc::clone(&transport);
        let listing_url = server.url("/listing");
        queued.push(tokio::spawn(async move {
            with_request_tracking(
                listing_tracking,
                listing_transport.fetch(SiteRequest::document(listing_url)),
            )
            .await
        }));
        tokio::task::yield_now().await;
        let cover_transport = Arc::clone(&transport);
        let cover_url = server.url("/cover");
        queued.push(tokio::spawn(async move {
            cover_transport
                .fetch_cover(SiteRequest::slide(cover_url), 1024)
                .await
        }));
        tokio::task::yield_now().await;
        let check_transport = Arc::clone(&transport);
        let check_url = server.url("/check");
        queued.push(tokio::spawn(async move {
            check_transport
                .fetch(SiteRequest::document(check_url))
                .await
        }));
        tokio::task::yield_now().await;

        // 대기 요청들이 자리 대기열에 들어가도록 잠시 둔다.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            server.arrivals().len(),
            8,
            "queued requests must wait while all seats are full: {:?}",
            server.arrivals()
        );

        let _ = gates.remove(0).send(());
        for task in queued {
            let _ = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("queued request did not finish on the freed seat")
                .expect("join queued request");
        }
        let queued_arrivals: Vec<String> = server
            .arrivals()
            .into_iter()
            .filter(|path| !path.starts_with("/hold/"))
            .collect();
        assert_eq!(
            queued_arrivals,
            vec!["/job/1", "/listing", "/cover", "/check", "/job/2", "/job/3"],
            "sides must alternate and one job's requests must keep their wait order"
        );

        for gate in gates {
            let _ = gate.send(());
        }
        for task in hold_tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("held request did not finish")
                .expect("join held request");
        }
    }
}
