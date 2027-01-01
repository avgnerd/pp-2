use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Invalid [`crate::EngineConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid engine configuration: {0}")]
pub struct ConfigError(pub String);

/// Typed failures produced by a [`crate::SiteTransport`] implementation.
#[derive(Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    /// 사이트가 `cf-mitigated: challenge`로 응답했다.
    ///
    /// 챌린지를 받은 요청 또는 리다이렉트 홉의 URL을 싣는다. 호출자는 이 URL로
    /// 설정된 사이트 출처의 챌린지와 다른 출처(예: 이미지 서버)에서 온 챌린지를
    /// 구분할 수 있다. 이 URL은 [`fmt::Debug`]에 나오지 않는다.
    #[error("the site requires a Clearance Session (challenge response)")]
    ChallengeRequired(Url),
    /// The site answered HTTP 403 without a challenge header.
    #[error("the site denied access (HTTP 403)")]
    AccessDenied,
    /// Connection establishment was reset repeatedly.
    #[error("connection establishment was reset repeatedly")]
    ConnectionResetExhausted,
    /// 내부용: 요청을 보내는 동안 네트워크 경로 세대가 바뀌었다. 엔진은 이
    /// 요청을 새 경로로 다시 보낸다.
    #[error("the network route changed before the request completed")]
    NetworkChanged,
    /// 프록시에 연결하지 못했거나 프록시가 연결을 거절했다.
    #[error("the proxy blocked the request")]
    ProxyBlocked,
    /// 내부용: 대기열 보류 때문에 새 요청을 보내지 않았다. 엔진이 보류를
    /// 기다린 뒤 같은 요청을 다시 보낸다.
    #[error("the new request was blocked by a queue hold")]
    HoldBlocked,
    /// The site answered HTTP 429.
    #[error("the site rate-limited the request (HTTP 429)")]
    RateLimited { retry_after: Option<Duration> },
    /// 표지 요청을 보내지 않았다. 그 서버가 `429` 대기 중이어서 표지는 기다리지
    /// 않고 바로 거부한다. 응답을 받은 것이 아니므로 엔진 오류에 HTTP 상태를
    /// 싣지 않는다.
    #[error("the cover request was not sent while the server is rate-limited")]
    RateLimitUnsent { retry_after: Duration },
    /// The requested resource does not exist.
    #[error("the requested resource was not found (HTTP 404)")]
    NotFound,
    /// A response arrived but was not the expected content.
    #[error("unexpected content: {0}")]
    UnexpectedContent(String),
    /// Any other non-success HTTP status.
    #[error("the site returned HTTP {status}")]
    HttpError { status: u16 },
    /// 응답을 기다리다 시간 초과됐다. 응답 자동 재시도 대상이다.
    #[error("request timed out: {0}")]
    ResponseTimeout(String),
    /// The request could not be completed (connection, body read).
    #[error("request failed: {0}")]
    RequestFailed(String),
}

impl fmt::Debug for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChallengeRequired(_) => f.write_str("ChallengeRequired(<URL redacted>)"),
            Self::AccessDenied => f.write_str("AccessDenied"),
            Self::ConnectionResetExhausted => f.write_str("ConnectionResetExhausted"),
            Self::NetworkChanged => f.write_str("NetworkChanged"),
            Self::ProxyBlocked => f.write_str("ProxyBlocked"),
            Self::HoldBlocked => f.write_str("HoldBlocked"),
            Self::RateLimited { retry_after } => write!(f, "RateLimited({retry_after:?})"),
            Self::RateLimitUnsent { retry_after } => write!(f, "RateLimitUnsent({retry_after:?})"),
            Self::NotFound => f.write_str("NotFound"),
            Self::UnexpectedContent(detail) => write!(f, "UnexpectedContent({detail:?})"),
            Self::HttpError { status } => write!(f, "HttpError {{ status: {status} }}"),
            Self::ResponseTimeout(detail) => write!(f, "ResponseTimeout({detail:?})"),
            Self::RequestFailed(detail) => write!(f, "RequestFailed({detail:?})"),
        }
    }
}

/// The HTTP adapter could not be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("could not build the HTTP client: {0}")]
pub struct TransportInitError(pub String);

/// Closed set of stable, machine-readable error codes that reach the UI.
///
/// Serialized as snake_case strings. Adding a variant is a deliberate contract
/// change; UI translates from these codes, never from `message` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// HTTP 404 while fetching the Article page, viewer document, or a Slide.
    NotFound,
    /// HTTP 403 without `cf-mitigated: challenge`.
    AccessDenied,
    /// HTTP 429 응답이거나, 요청을 보내지 않고 거부한 표지 요청의 서버 `429` 대기.
    /// 응답을 받았으면 `status`(429)와, 헤더가 숫자 초면 `retryAfterSeconds`를 싣는다.
    /// 보내지 않고 거부했으면 `status`가 없고 남은 시간을 초로 올림한 `retryAfterSeconds`
    /// (1 이상)를 싣는다.
    RateLimited,
    /// Any other non-success HTTP status. Carries `status`.
    HttpError,
    /// The request failed before an HTTP status arrived (connection, timeout, body read).
    NetworkError,
    /// A request was still challenged after a Clearance Session renewal attempt.
    ChallengeRequired,
    /// The ClearanceProvider reported that verification was dismissed.
    ClearanceRejected,
    /// The ClearanceProvider reported that verification cannot be provided.
    ClearanceUnavailable,
    /// The transport reported repeated connection-establishment resets.
    ConnectionResetExhausted,
    /// A response body was not usable content (for example, a document was not UTF-8).
    UnexpectedContent,
    /// The site layout did not match: missing metadata, missing/empty/ambiguous Slide Sequence,
    /// malformed Slide entry, or a Slide without a usable source extension.
    SiteLayoutChanged,
    /// 이어받기 전에 다시 읽은 viewer의 **Slide Sequence**가 저장된 기록과 다르다.
    ArticleChanged,
    /// A file-system operation failed. Carries `path`; Slide writes also carry `slideIndex`.
    IoError,
    /// The engine could not build a document URL from the configured site base URL.
    ConfigurationError,
    /// A download root in Settings was not an absolute path. Carries `path`.
    DownloadRootNotAbsolute,
    /// A download root in Settings exists but is not a folder (it is a file). Carries `path`.
    DownloadRootNotAFolder,
    /// A download root's drive or parent folder cannot be reached or created. Carries `path`.
    DownloadRootUnavailable,
    /// A download root exists but a probe file could not be written and removed there. Carries `path`.
    DownloadRootNotWritable,
    /// 출력 이름 템플릿에 모르는 토큰이 있거나 중괄호 짝이 맞지 않는다.
    OutputTemplateUnknownToken,
    /// 출력 이름 템플릿이 비어 있거나 잘못된 경로 구간·문자를 포함한다.
    OutputTemplateInvalidPath,
    /// 저장 폴더와 출력 템플릿이 240 UTF-16 코드 단위 경로 예산에 들어가지 못한다.
    OutputPathTooLong,
    /// 동시에 받는 **Download Job** 수가 허용 범위(1~5)를 벗어났다.
    MaxConcurrentJobsOutOfRange,
    /// 작업마다 동시에 받는 **Slide** 수가 허용 범위(1~10)를 벗어났다.
    MaxConcurrentSlidesPerJobOutOfRange,
    /// 앱 전체의 동시 요청 수가 허용 범위(8~12)를 벗어났다.
    MaxConcurrentRequestsOutOfRange,
    /// 한 묶음의 **Listing** 쪽 수가 허용 범위(1~50)를 벗어났다.
    ListingBatchPagesOutOfRange,
    /// 직접 지정한 프록시 주소의 형식이 잘못됐다. 빈 값, 공백·따옴표·구분자·경로가
    /// 섞인 값, `호스트:포트` 형식이 아닌 값이 해당한다.
    ProxyAddressInvalid,
    /// 직접 지정한 프록시 주소에 포트가 없거나 포트가 1~65535 밖이다.
    ProxyPortInvalid,
    /// 직접 지정한 프록시 주소에 계정 정보가 들어 있다.
    ProxyCredentialsUnsupported,
    /// SQLite 저장이나 휴지통 기록 파일 쓰기에 실패했다. 위치를 알 수 있으면 `path`를 싣는다.
    StorageError,
    /// Defensive failure: a Download Job disappeared before its worker started.
    InternalError,
    /// 교체 중 실패해 이전 결과물을 되돌리지 못했고, 기록된 백업이 남아 있다.
    /// `path`는 남아 있는 백업 위치다.
    ReplacementBackupRemaining,
    /// 교체 중 이전 결과물을 옮기거나 새 결과물을 놓지 못했지만, 이전 결과물은
    /// 원래 자리에 있다. `path`는 실패한 경로다.
    ReplacementFailed,
    /// 파일을 Windows 휴지통으로 보낼 수 없어 지우지 않았다. `path`는 대상 경로다.
    TrashUnavailable,
    /// 다른 Article의 **Completed History**도 같은 경로를 가리켜 파일을 지우지
    /// 않았다. `path`는 그 경로다.
    SharedOutputPath,
    /// 결과물 경로가 연결(junction·symbolic link)이어서 지우지 않았다.
    /// `path`는 연결 경로다.
    OutputPathIsLink,
    /// 진행 중인 교체 작업이 다루는 경로여서 지금은 지울 수 없다. `path`는
    /// 대상 경로다.
    OutputInUseByReplacement,
    /// 기록된 결과물이 그 자리에 없거나 종류가 다르거나 저장 위치에 닿을 수
    /// 없다. `path`는 기록된 경로이며, 없는 작업이나 기록 자체가 없으면 생략한다.
    OutputMissing,
}

/// 실패한 Download Job에 저장하거나 엔진 작업 자체가 실패했을 때 돌려주는
/// 구조화된 오류.
///
/// `code`와 영어 `message`는 항상 있다. 선택적 세부 필드는 해당하지 않으면
/// JSON에서 생략한다:
///
/// - `status`: HTTP에서 파생된 코드의 HTTP 응답 상태
/// - `path`: `io_error`의 파일 시스템 경로
/// - `retryAfterSeconds`: `rate_limited`의 숫자 `Retry-After` 힌트, 또는 보내기
///   전에 거부한 표지 요청의 남은 시간을 올림한 초
/// - `slideIndex`: 오류가 특정 Slide에 관한 것일 때 Slide Sequence의 1부터 세는 위치
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct EngineError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide_index: Option<u32>,
}

impl EngineError {
    /// 주어진 코드와 메시지로 선택적 세부 필드가 없는 [`EngineError`]를 만든다.
    /// 셸처럼 엔진 밖에서 사용자에게 보여 줄 구조화 오류를 만들 때 쓴다.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            status: None,
            path: None,
            retry_after_seconds: None,
            slide_index: None,
        }
    }

    pub(crate) fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub(crate) fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub(crate) fn with_retry_after_seconds(mut self, seconds: u64) -> Self {
        self.retry_after_seconds = Some(seconds);
        self
    }

    pub(crate) fn with_slide_index(mut self, slide_index: u32) -> Self {
        self.slide_index = Some(slide_index);
        self
    }

    pub(crate) fn with_optional_slide_index(mut self, slide_index: Option<u32>) -> Self {
        self.slide_index = slide_index;
        self
    }
}

impl TransportError {
    /// 전송 실패를 화면에 보여 줄 구조화 [`EngineError`]로 바꾼다.
    ///
    /// `subject`는 "Article page", "viewer document", "Slide 1 (url)",
    /// "clearance verification"처럼 요청 대상을 가리키는 관사 없는 명사구다.
    /// 메시지는 영어이며 쿠키 이름·값·세션 정보는 넣지 않는다. 오류 코드, HTTP
    /// `status`, `retry_after_seconds` 매핑과 고정 문구는 모두 여기서만 정한다.
    /// 특정 **Slide**에 대한 오류라면 호출자가 `EngineError::slide_index`를 따로
    /// 채운다.
    pub fn into_engine_error(self, subject: &str) -> EngineError {
        match self {
            TransportError::ChallengeRequired(_) => EngineError::new(
                ErrorCode::ChallengeRequired,
                format!(
                    "The site requires a Clearance Session for the {subject} (challenge response)."
                ),
            ),
            TransportError::AccessDenied => EngineError::new(
                ErrorCode::AccessDenied,
                format!("The site denied access to the {subject} (HTTP 403)."),
            )
            .with_status(403),
            TransportError::ConnectionResetExhausted => EngineError::new(
                ErrorCode::ConnectionResetExhausted,
                format!(
                    "The connection was reset repeatedly while fetching the {subject}. Check your network or proxy and try again."
                ),
            ),
            TransportError::NetworkChanged => EngineError::new(
                ErrorCode::NetworkError,
                format!("The network route changed while fetching the {subject}."),
            ),
            TransportError::ProxyBlocked => EngineError::new(
                ErrorCode::NetworkError,
                format!("The proxy blocked the {subject}. Check the proxy settings and try again."),
            ),
            TransportError::HoldBlocked => EngineError::new(
                ErrorCode::InternalError,
                format!(
                    "A new request for the {subject} was deferred until the queue hold clears."
                ),
            ),
            TransportError::RateLimited { retry_after } => {
                let message = match retry_after {
                    Some(delay) => format!(
                        "The site rate-limited the request for the {subject} (HTTP 429; retry after {}s).",
                        delay.as_secs()
                    ),
                    None => format!(
                        "The site rate-limited the request for the {subject} (HTTP 429)."
                    ),
                };
                let error = EngineError::new(ErrorCode::RateLimited, message).with_status(429);
                match retry_after {
                    Some(delay) => error.with_retry_after_seconds(delay.as_secs()),
                    None => error,
                }
            }
            TransportError::RateLimitUnsent { retry_after } => {
                let seconds = retry_after
                    .as_secs()
                    .saturating_add(u64::from(retry_after.subsec_nanos() > 0))
                    .max(1);
                EngineError::new(
                    ErrorCode::RateLimited,
                    format!(
                        "The request for the {subject} was not sent because the site is rate-limited; retry after {seconds}s."
                    ),
                )
                .with_retry_after_seconds(seconds)
            }
            TransportError::NotFound => EngineError::new(
                ErrorCode::NotFound,
                format!("The {subject} was not found (HTTP 404)."),
            )
            .with_status(404),
            TransportError::UnexpectedContent(detail) => EngineError::new(
                ErrorCode::UnexpectedContent,
                format!("Unexpected content for the {subject}: {detail}"),
            ),
            TransportError::HttpError { status } => EngineError::new(
                ErrorCode::HttpError,
                format!("The site returned HTTP {status} for the {subject}."),
            )
            .with_status(status),
            TransportError::ResponseTimeout(detail) => EngineError::new(
                ErrorCode::NetworkError,
                format!("Could not fetch the {subject}: request timed out: {detail}"),
            ),
            TransportError::RequestFailed(detail) => EngineError::new(
                ErrorCode::NetworkError,
                format!("Could not fetch the {subject}: {detail}"),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub(crate) struct SiteLayoutError {
    pub message: String,
    pub slide_index: Option<u32>,
}

impl SiteLayoutError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            slide_index: None,
        }
    }

    pub(crate) fn for_slide(slide_index: u32, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            slide_index: Some(slide_index),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUBJECT: &str = "clearance verification";

    #[test]
    fn transport_errors_map_to_stable_codes_status_and_retry_hints() {
        let challenge = TransportError::ChallengeRequired(
            Url::parse("https://hentaipaw.com/articles/1").expect("valid challenged URL"),
        )
        .into_engine_error(SUBJECT);
        assert_eq!(challenge.code, ErrorCode::ChallengeRequired);
        assert_eq!(challenge.status, None);
        assert_eq!(challenge.retry_after_seconds, None);

        let denied = TransportError::AccessDenied.into_engine_error(SUBJECT);
        assert_eq!(denied.code, ErrorCode::AccessDenied);
        assert_eq!(denied.status, Some(403));
        assert_eq!(denied.retry_after_seconds, None);

        let exhausted = TransportError::ConnectionResetExhausted.into_engine_error(SUBJECT);
        assert_eq!(exhausted.code, ErrorCode::ConnectionResetExhausted);
        assert_eq!(exhausted.status, None);

        let limited = TransportError::RateLimited {
            retry_after: Some(Duration::from_secs(7)),
        }
        .into_engine_error(SUBJECT);
        assert_eq!(limited.code, ErrorCode::RateLimited);
        assert_eq!(limited.status, Some(429));
        assert_eq!(limited.retry_after_seconds, Some(7));
        assert!(
            limited.message.contains("retry after 7s"),
            "{}",
            limited.message
        );

        let limited_without_hint =
            TransportError::RateLimited { retry_after: None }.into_engine_error(SUBJECT);
        assert_eq!(limited_without_hint.code, ErrorCode::RateLimited);
        assert_eq!(limited_without_hint.status, Some(429));
        assert_eq!(limited_without_hint.retry_after_seconds, None);

        let unsent = TransportError::RateLimitUnsent {
            retry_after: Duration::from_millis(1),
        }
        .into_engine_error(SUBJECT);
        assert_eq!(unsent.code, ErrorCode::RateLimited);
        assert_eq!(unsent.status, None);
        assert_eq!(unsent.retry_after_seconds, Some(1));
        assert!(
            unsent.message.contains("retry after 1s"),
            "{}",
            unsent.message
        );

        let unsent_rounded = TransportError::RateLimitUnsent {
            retry_after: Duration::from_millis(1_500),
        }
        .into_engine_error(SUBJECT);
        assert_eq!(unsent_rounded.code, ErrorCode::RateLimited);
        assert_eq!(unsent_rounded.status, None);
        assert_eq!(unsent_rounded.retry_after_seconds, Some(2));
        assert!(
            unsent_rounded.message.contains("retry after 2s"),
            "{}",
            unsent_rounded.message
        );

        let not_found = TransportError::NotFound.into_engine_error(SUBJECT);
        assert_eq!(not_found.code, ErrorCode::NotFound);
        assert_eq!(not_found.status, Some(404));

        let unexpected =
            TransportError::UnexpectedContent("not HTML".to_string()).into_engine_error(SUBJECT);
        assert_eq!(unexpected.code, ErrorCode::UnexpectedContent);
        assert_eq!(unexpected.status, None);

        let http = TransportError::HttpError { status: 503 }.into_engine_error(SUBJECT);
        assert_eq!(http.code, ErrorCode::HttpError);
        assert_eq!(http.status, Some(503));

        let network =
            TransportError::RequestFailed("timed out".to_string()).into_engine_error(SUBJECT);
        assert_eq!(network.code, ErrorCode::NetworkError);
        assert_eq!(network.status, None);

        let response_timeout = TransportError::ResponseTimeout("connection closed".to_string())
            .into_engine_error(SUBJECT);
        assert_eq!(response_timeout.code, ErrorCode::NetworkError);
        assert_eq!(response_timeout.status, None);
        assert_eq!(
            response_timeout.message,
            "Could not fetch the clearance verification: request timed out: connection closed"
        );

        for error in [
            challenge,
            denied,
            exhausted,
            limited,
            limited_without_hint,
            unsent,
            unsent_rounded,
            not_found,
            unexpected,
            http,
            network,
            response_timeout,
        ] {
            assert_eq!(error.path, None);
            assert_eq!(error.slide_index, None);
            assert!(!error.message.is_empty());
        }
    }

    #[test]
    fn transport_error_messages_use_the_subject_and_never_leak_cookie_material() {
        let secret = "SECRET_COOKIE_VALUE_123";
        let challenged_url = Url::parse(&format!(
            "https://hentaipaw.com/articles/1?cf_clearance={secret}"
        ))
        .expect("valid challenged URL");
        let errors = [
            TransportError::ChallengeRequired(challenged_url),
            TransportError::AccessDenied,
            TransportError::ConnectionResetExhausted,
            TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(7)),
            },
            TransportError::RateLimited { retry_after: None },
            TransportError::RateLimitUnsent {
                retry_after: Duration::from_millis(1_500),
            },
            TransportError::NotFound,
            TransportError::UnexpectedContent("the body was not HTML".to_string()),
            TransportError::HttpError { status: 502 },
            TransportError::ResponseTimeout("the response stalled".to_string()),
            TransportError::RequestFailed("the connection closed".to_string()),
        ];
        for error in errors {
            let engine = error.into_engine_error("viewer document");
            let rendered = format!("{engine} {engine:?}");
            for forbidden in ["cf_clearance", "__cf_bm", secret, "cookie", "Cookie"] {
                assert!(
                    !rendered.contains(forbidden),
                    "message leaked cookie material {forbidden:?}: {rendered}"
                );
            }
            assert!(engine.message.is_ascii(), "{}", engine.message);
        }

        assert_eq!(
            TransportError::ChallengeRequired(
                Url::parse("https://hentaipaw.com/articles/1").expect("valid URL")
            )
            .into_engine_error(SUBJECT)
            .message,
            "The site requires a Clearance Session for the clearance verification (challenge response)."
        );
        assert_eq!(
            TransportError::NotFound
                .into_engine_error("Article page")
                .message,
            "The Article page was not found (HTTP 404)."
        );
        assert_eq!(
            TransportError::UnexpectedContent("not HTML".to_string())
                .into_engine_error("Article page")
                .message,
            "Unexpected content for the Article page: not HTML"
        );
        assert_eq!(
            TransportError::RequestFailed("timed out".to_string())
                .into_engine_error("Article page")
                .message,
            "Could not fetch the Article page: timed out"
        );
        assert_eq!(
            TransportError::AccessDenied
                .into_engine_error(SUBJECT)
                .message,
            "The site denied access to the clearance verification (HTTP 403)."
        );
        assert_eq!(
            TransportError::ConnectionResetExhausted
                .into_engine_error(SUBJECT)
                .message,
            "The connection was reset repeatedly while fetching the clearance verification. Check your network or proxy and try again."
        );
        assert_eq!(
            TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(7)),
            }
            .into_engine_error(SUBJECT)
            .message,
            "The site rate-limited the request for the clearance verification (HTTP 429; retry after 7s)."
        );
        assert_eq!(
            TransportError::RateLimited { retry_after: None }
                .into_engine_error(SUBJECT)
                .message,
            "The site rate-limited the request for the clearance verification (HTTP 429)."
        );
        assert_eq!(
            TransportError::RateLimitUnsent {
                retry_after: Duration::from_millis(1_500),
            }
            .into_engine_error(SUBJECT)
            .message,
            "The request for the clearance verification was not sent because the site is rate-limited; retry after 2s."
        );
        assert_eq!(
            TransportError::HttpError { status: 503 }
                .into_engine_error(SUBJECT)
                .message,
            "The site returned HTTP 503 for the clearance verification."
        );
    }

    #[test]
    fn challenge_error_debug_hides_its_url() {
        let challenged =
            Url::parse("https://hentaipaw.com/articles/1?cf_clearance=SECRET_DEBUG_COOKIE")
                .expect("valid challenged URL");
        let error = TransportError::ChallengeRequired(challenged.clone());
        assert_eq!(error, TransportError::ChallengeRequired(challenged));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("cf_clearance"), "{rendered}");
        assert!(!rendered.contains("SECRET_DEBUG_COOKIE"), "{rendered}");
        assert!(!rendered.contains("https://"), "{rendered}");
    }
}
