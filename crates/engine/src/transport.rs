//! `reqwest` 기반 **SiteTransport** 구현.
//!
//! 이 모듈은 설정된 사이트 출처(스킴·호스트·포트)를 알고, 메모리 안의
//! **Clearance Session**(쿠키 + WebView2 User-Agent)을 요청에 반영한다. 쿠키는
//! 행을 만들지 않고 직접 `Cookie` 헤더로 만들며, 리다이렉트를 따라갈 때마다
//! 목적지 출처를 다시 비교한다.

use std::fmt;
use std::io::ErrorKind;
use std::sync::{Once, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, COOKIE, LOCATION, REFERER, RETRY_AFTER,
    USER_AGENT,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{TransportError, TransportInitError};
use crate::session::{ClearanceSession, SiteOrigin};

/// 세션이 없을 때 모든 요청에 쓰는 앱의 User-Agent.
const APP_USER_AGENT: &str = concat!("HentaiPawDownloader/", env!("CARGO_PKG_VERSION"));

/// 문서와 **Slide**에 각각 맞는 `Accept` 헤더. 실제 사이트 스파이크에서 쓴 값이다.
const DOCUMENT_ACCEPT: &str = "text/html";
const SLIDE_ACCEPT: &str = "image/*,*/*;q=0.8";
const ACCEPT_LANGUAGE_VALUE: &str = "ko,en;q=0.8";

/// 성공한 응답을 기다리는 동안 한 번의 읽기 사이에 허용하는 시간.
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 세션 확인 전체에 허용하는 기본 마감 시간.
const DEFAULT_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(90);

/// 응답 실패 뒤 자동 재시도의 첫 대기 시간과 상한.
const DEFAULT_RESPONSE_RETRY_INITIAL_DELAY: Duration = Duration::from_secs(1);
const DEFAULT_RESPONSE_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);
/// 첫 시도 뒤에 더 시도할 수 있는 최대 횟수.
const MAX_RESPONSE_RETRIES: usize = 3;
/// 이보다 긴 `Retry-After`는 기다리지 않고 바로 `rate_limited`로 끝낸다.
const RETRY_AFTER_LIMIT: Duration = Duration::from_secs(60);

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
/// 최대 3번 더 시도한다. `response_retry_initial_delay`에서
/// 시작해 두 배씩 늘어나며 상한 `response_retry_max_delay`를 넘지 않고, 매번
/// 80~100% 사이의 무작위 값으로 조금씩 달라진다. `429`에 `Retry-After`가 있으면
/// 그 값 이상 기다리되, 60초를 넘으면 기다리지 않고 바로 실패한다. 세션 확인
/// 요청에는 이 응답 재시도를 적용하지 않는다. 테스트는 두 지연 값을 줄여
/// 자동 재시도를 빠르게 확인한다.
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
    /// 자동 재시도 대기 시간의 상한.
    pub response_retry_max_delay: Duration,
}

impl RetryPolicy {
    /// 새 정책을 만든다. `verification_timeout`과 응답 재시도 지연은 기본값으로
    /// 채운다. 값의 유효성은 [`ReqwestSiteTransport`]를 만들 때 검사한다.
    pub fn new(budget: Duration, interval: Duration, attempt_timeout: Duration) -> Self {
        Self {
            budget,
            interval,
            attempt_timeout,
            verification_timeout: DEFAULT_VERIFICATION_TIMEOUT,
            response_retry_initial_delay: DEFAULT_RESPONSE_RETRY_INITIAL_DELAY,
            response_retry_max_delay: DEFAULT_RESPONSE_RETRY_MAX_DELAY,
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
            response_retry_max_delay: DEFAULT_RESPONSE_RETRY_MAX_DELAY,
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
}

/// Port for fetching documents and **Slides**.
///
/// The engine never assumes that a **Slide** shares the configured site origin:
/// every **Slide** is fetched from the absolute URL found in the **Slide Sequence**.
#[async_trait]
pub trait SiteTransport: Send + Sync {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError>;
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
    session: RwLock<Option<ClearanceSession>>,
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
            ("response_retry_max_delay", retry.response_retry_max_delay),
        ] {
            if deadline_now.checked_add(value).is_none() {
                return Err(TransportInitError(format!(
                    "the retry policy {field} is too large to represent as a deadline"
                )));
            }
        }
        let mut builder = reqwest::Client::builder()
            .user_agent(APP_USER_AGENT)
            .connect_timeout(retry.attempt_timeout)
            .read_timeout(read_timeout)
            // 리다이렉트는 직접 따라가며 홉마다 출처를 다시 검사한다.
            .redirect(reqwest::redirect::Policy::none());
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
        Ok(Self {
            client,
            site_origin,
            loopback_only,
            retry,
            session: RwLock::new(None),
        })
    }

    fn current_session(&self) -> Option<ClearanceSession> {
        self.session
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 후보 세션으로 `verify_url`에 실제 다운로드용 연결로 요청해 확인한다.
    ///
    /// 쿠키가 없거나 User-Agent가 비어 있거나 `verify_url`이 설정된 사이트
    /// 출처 밖이면 요청을 보내지 않고 거부한다. 확인은 연결 재시도·사이트 안
    /// 리다이렉트·본문 읽기를 포함해 [`RetryPolicy::verification_timeout`] 안에
    /// 끝나야 하며, 넘으면 `RequestFailed`로 실패한다. 사이트 출처 밖으로 가는
    /// 리다이렉트는 그 주소에 요청하지 않고 `UnexpectedContent`로 실패한다.
    /// 통과하면 확인한 출처를 함께 가진 [`VerifiedSession`]을 돌려준다.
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
        let verification = async {
            self.fetch_with_session(&request, Some(&session), RedirectScope::SiteOriginOnly)
                .await
                .map_err(|failure| failure.error)?;
            Ok(VerifiedSession {
                session,
                origin: self.site_origin.clone(),
            })
        };
        match tokio::time::timeout(self.retry.verification_timeout, verification).await {
            Ok(result) => result,
            Err(_) => Err(TransportError::RequestFailed(format!(
                "timed out while verifying the clearance session after {:?}",
                self.retry.verification_timeout
            ))),
        }
    }

    /// 확인을 통과한 세션을 다운로드용 메모리 세션으로 설치한다.
    ///
    /// [`VerifiedSession`]은 [`Self::verify_session`]이 통과시킨 값만 만들 수
    /// 있으므로 확인되지 않은 세션은 설치할 수 없다. 확인한 출처가 이 전송의
    /// 사이트 출처와 다르면 설치하지 않고 `UnexpectedContent`를 돌려준다. 이전
    /// 세션이 있으면 교체한다.
    pub fn install_session(&self, verified: VerifiedSession) -> Result<(), TransportError> {
        if verified.origin != self.site_origin {
            return Err(TransportError::UnexpectedContent(
                "the clearance session was verified for another site origin".to_string(),
            ));
        }
        *self
            .session
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(verified.session);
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

    /// `redirects`가 [`RedirectScope::SiteOriginOnly`]이면 사이트 출처 밖
    /// 리다이렉트를 따르지 않는다.
    ///
    /// 한 번의 요청과 리다이렉트 추적을 수행하고, 응답 실패가 자동 재시도
    /// 대상인지 함께 돌려준다. 응답 본문 읽기 실패와 리다이렉트 처리 실패는
    /// 여기서 바로 끝나고 다시 시도하지 않는다.
    async fn fetch_with_session(
        &self,
        request: &SiteRequest,
        session: Option<&ClearanceSession>,
        redirects: RedirectScope,
    ) -> Result<SiteResponse, ResponseFailure> {
        const MAX_REDIRECTS: usize = 10;

        let mut url = request.url.clone();
        let mut redirects_followed = 0usize;
        loop {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(ResponseFailure::never(TransportError::UnexpectedContent(
                    "unsupported URL scheme".to_string(),
                )));
            }
            if self.loopback_only && !is_loopback_host(&url) {
                return Err(ResponseFailure::never(loopback_refusal(false)));
            }
            let response = self.send_with_retry(&url, request.kind, session).await?;
            let status = response.status();
            let headers = response.headers().clone();
            // 챌린지가 리다이렉트와 함께 올 수 있으므로 Location을 따르기 전에
            // 처리한다. 챌린지 URL은 이 홉의 URL이다.
            if is_challenge(&headers) {
                return Err(ResponseFailure::never(TransportError::ChallengeRequired(
                    url,
                )));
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
                        ResponseFailure::never(TransportError::UnexpectedContent(
                            "redirect has a non-text Location header".to_string(),
                        ))
                    })?;
                    let next = url.join(location.trim()).map_err(|_| {
                        ResponseFailure::never(TransportError::UnexpectedContent(
                            "redirect has an invalid Location URL".to_string(),
                        ))
                    })?;
                    if redirects == RedirectScope::SiteOriginOnly
                        && !self.site_origin.matches(&next)
                    {
                        return Err(ResponseFailure::never(TransportError::UnexpectedContent(
                            "the clearance verification redirect leaves the configured site origin"
                                .to_string(),
                        )));
                    }
                    if redirects_followed >= MAX_REDIRECTS {
                        return Err(ResponseFailure::never(TransportError::RequestFailed(
                            format!("too many redirects (more than {MAX_REDIRECTS})"),
                        )));
                    }
                    if self.loopback_only && !is_loopback_host(&next) {
                        return Err(ResponseFailure::never(loopback_refusal(true)));
                    }
                    redirects_followed += 1;
                    url = next;
                    continue;
                }
            }

            if status == StatusCode::FORBIDDEN {
                return Err(ResponseFailure::never(TransportError::AccessDenied));
            }
            if status == StatusCode::NOT_FOUND {
                return Err(ResponseFailure::never(TransportError::NotFound));
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(ResponseFailure {
                    error: TransportError::RateLimited {
                        retry_after: parse_retry_after(&headers),
                    },
                    retry: ResponseRetry::RateLimited,
                });
            }
            if !status.is_success() {
                let retry = if status.is_server_error() {
                    ResponseRetry::ServerError
                } else {
                    ResponseRetry::Never
                };
                return Err(ResponseFailure {
                    error: TransportError::HttpError {
                        status: status.as_u16(),
                    },
                    retry,
                });
            }
            if status != StatusCode::OK {
                return Err(ResponseFailure::never(TransportError::UnexpectedContent(
                    format!("the server returned HTTP {status} instead of 200 OK"),
                )));
            }
            let final_url = response.url().clone();
            let bytes = response
                .bytes()
                .await
                .map_err(|error| {
                    let timed_out = error.is_timeout();
                    let error = error.without_url();
                    let detail = if timed_out {
                        "timed out while reading the response body"
                    } else {
                        "could not read response body"
                    };
                    ResponseFailure::never(TransportError::RequestFailed(format!(
                        "{detail}: {error}"
                    )))
                })?
                .to_vec();
            return Ok(SiteResponse { bytes, final_url });
        }
    }

    /// 요청을 보내고, 연결 수립 중 끊김·시간 초과만 마감 전까지 순서대로 다시
    /// 시도한다.
    ///
    /// 첫 시도는 즉시 시작한다. 재시도 가능한 연결 수립 실패 뒤 `deadline`이
    /// 지났으면 포기하고, 아니면 `interval`만큼 쉰 뒤에도 아직 마감 전일 때 다음
    /// 시도를 시작한다. 마지막 시도는 마감을 넘겨 끝날 수 있지만, 그 시도 자체의
    /// 연결 제한은 `attempt_timeout` 그대로다.
    ///
    /// 재시도 루프는 이 future 안에서 돈다. 호출자가 future를 버리면 진행 중인
    /// 연결 시도와 `sleep`이 함께 즉시 취소되며, 백그라운드에서 계속 시도하는
    /// 태스크를 만들지 않는다. 응답 대기 중 시간 초과는 여기서 다시 시도하지
    /// 않고 응답 자동 재시도 대상으로 표시한다.
    async fn send_with_retry(
        &self,
        url: &Url,
        kind: ResourceKind,
        session: Option<&ClearanceSession>,
    ) -> Result<reqwest::Response, ResponseFailure> {
        let deadline = Instant::now() + self.retry.budget;
        loop {
            let request = self
                .build_request(url, kind, session)
                .map_err(ResponseFailure::never)?;
            match request.send().await {
                Ok(response) => return Ok(response),
                Err(error) if is_retryable_connect_failure(&error) => {
                    if Instant::now() >= deadline {
                        return Err(ResponseFailure::never(
                            TransportError::ConnectionResetExhausted,
                        ));
                    }
                    if !self.retry.interval.is_zero() {
                        tokio::time::sleep(self.retry.interval).await;
                    }
                    if Instant::now() >= deadline {
                        return Err(ResponseFailure::never(
                            TransportError::ConnectionResetExhausted,
                        ));
                    }
                }
                Err(error) => {
                    let timed_out = error.is_timeout();
                    let error = map_request_error(error);
                    return Err(ResponseFailure {
                        error,
                        retry: if timed_out {
                            ResponseRetry::Timeout
                        } else {
                            ResponseRetry::Never
                        },
                    });
                }
            }
        }
    }

    /// 응답 실패를 정책에 따라 자동 재시도한다.
    ///
    /// 응답 시간 초과·`5xx`·`429`만 최대 [`MAX_RESPONSE_RETRIES`]번 더 시도한다.
    /// `429`에 `Retry-After`가 있으면 그만큼 이상 기다리되 60초를 넘으면 기다리지
    /// 않고 실패한다. 다른 오류는 바로 돌려준다.
    async fn fetch_with_response_retries(
        &self,
        request: &SiteRequest,
    ) -> Result<SiteResponse, TransportError> {
        let mut retry_index = 0usize;
        loop {
            let session = self.current_session();
            match self
                .fetch_with_session(request, session.as_ref(), RedirectScope::Any)
                .await
            {
                Ok(response) => return Ok(response),
                Err(failure) => {
                    let Some(delay) = self.response_retry_delay(retry_index, &failure) else {
                        return Err(failure.error);
                    };
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    retry_index += 1;
                }
            }
        }
    }

    fn response_retry_delay(
        &self,
        retry_index: usize,
        failure: &ResponseFailure,
    ) -> Option<Duration> {
        if failure.retry == ResponseRetry::Never || retry_index >= MAX_RESPONSE_RETRIES {
            return None;
        }
        let backoff = jittered_response_retry_delay(
            self.retry.response_retry_initial_delay,
            self.retry.response_retry_max_delay,
            retry_index,
            retry_jitter_seed(),
        );
        if failure.retry == ResponseRetry::RateLimited {
            if let TransportError::RateLimited {
                retry_after: Some(retry_after),
            } = &failure.error
            {
                if *retry_after > RETRY_AFTER_LIMIT {
                    return None;
                }
                return Some((*retry_after).max(backoff));
            }
        }
        Some(backoff)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseRetry {
    Never,
    Timeout,
    ServerError,
    RateLimited,
}

struct ResponseFailure {
    error: TransportError,
    retry: ResponseRetry,
}

impl ResponseFailure {
    fn never(error: TransportError) -> Self {
        Self {
            error,
            retry: ResponseRetry::Never,
        }
    }
}

#[async_trait]
impl SiteTransport for ReqwestSiteTransport {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError> {
        self.fetch_with_response_retries(&request).await
    }
}

/// 응답 실패 자동 재시도의 대기 시간을 무작위로 조금씩 흔든다.
///
/// `retry_index`는 0부터 시작하는 재시도 순번이다. 기준값은 첫 지연에서 두 배씩
/// 늘어나 상한을 넘지 않고, 매번 80~100% 사이의 무작위 배율을 곱한다. 그래서
/// 상한에 닿기 전까지는 앞 재시도보다 항상 더 오래 기다리고, 같은 순번에서도
/// 값이 조금씩 달라진다.
fn jittered_response_retry_delay(
    initial: Duration,
    max: Duration,
    retry_index: usize,
    random: u64,
) -> Duration {
    if initial.is_zero() || max.is_zero() {
        return Duration::ZERO;
    }
    let exponent = u32::try_from(retry_index.min(30)).unwrap_or(30);
    let capped = initial.saturating_mul(1u32 << exponent).min(max);
    // 80%에서 100% 사이. 상한을 넘지 않게 아래로만 흔든다.
    let percent = 80 + (random % 21) as u32;
    capped.mul_f64(f64::from(percent) / 100.0)
}

fn retry_jitter_seed() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, AtomicOrdering::Relaxed));
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
    );
    hasher.finish()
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
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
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
        TransportError::RequestFailed(format!("request timed out: {error}"))
    } else {
        TransportError::RequestFailed(error.to_string())
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(policy.response_retry_max_delay, Duration::from_secs(30));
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
        let max = Duration::from_secs(10);
        let mut previous = Duration::ZERO;
        for retry_index in 0..3 {
            let base = initial.saturating_mul(1u32 << retry_index as u32);
            let low = base.mul_f64(0.8);
            let mut seen = std::collections::HashSet::new();
            for seed in 0..64u64 {
                let delay = jittered_response_retry_delay(initial, max, retry_index, seed);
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
            jittered_response_retry_delay(Duration::ZERO, max, 0, 7),
            Duration::ZERO
        );
        assert_eq!(
            jittered_response_retry_delay(initial, Duration::ZERO, 0, 7),
            Duration::ZERO
        );
        assert!(
            jittered_response_retry_delay(initial, Duration::from_millis(150), 2, 7)
                <= Duration::from_millis(150),
            "the cap holds before jitter"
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
            ReqwestSiteTransport::with_policy(origin, Duration::from_secs(1), zero_verification)
                .is_err(),
            "a zero verification timeout must be rejected"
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
                "response_retry_max_delay",
                RetryPolicy {
                    response_retry_max_delay: Duration::MAX,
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

        let response = tokio::time::timeout(
            Duration::from_secs(6),
            transport.fetch(SiteRequest::document(url)),
        )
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
        let error = tokio::time::timeout(
            Duration::from_secs(6),
            transport.fetch(SiteRequest::document(url)),
        )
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
}
