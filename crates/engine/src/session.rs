//! 설정된 사이트 출처와 메모리에만 두는 **Clearance Session**.
//!
//! 쿠키는 민감 정보이므로 이 모듈 밖으로 직렬화하거나 `Debug`/오류 문자열에
//! 드러내지 않는다.

use std::fmt;

use url::Url;

use crate::error::TransportInitError;

/// 설정된 사이트의 출처(스킴, 호스트, 포트).
///
/// 쿠키를 붙일지, 그리고 인증 챌린지를 인증 창으로 풀 수 있는지 판단하는
/// 유일한 기준이다. 스킴·호스트·포트 중 하나라도 다르면 다른 출처다. 하위
/// 도메인, 다른 포트, http로 낮춘 주소에는 같은 사이트의 쿠키를 붙이지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SiteOrigin(url::Origin);

impl SiteOrigin {
    /// URL에서 http/https 출처를 뽑는다. 경로·쿼리·프래그먼트는 무시한다.
    ///
    /// `url::Url::origin()`이 기본 포트를 채우고 호스트를 소문자로 정규화하므로
    /// `https://hentaipaw.com/`과 `https://hentaipaw.com:443/x`는 같은 출처다.
    pub fn from_url(url: &Url) -> Result<Self, TransportInitError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(TransportInitError(format!(
                "site origin must use http or https, got scheme {:?}",
                url.scheme()
            )));
        }
        match url.origin() {
            url::Origin::Tuple(scheme, host, port) => {
                Ok(Self(url::Origin::Tuple(scheme, host, port)))
            }
            url::Origin::Opaque(_) => Err(TransportInitError(
                "site origin must not be opaque".to_string(),
            )),
        }
    }

    /// `url`이 스킴·호스트·포트 모두 이 출처와 같으면 `true`.
    pub fn matches(&self, url: &Url) -> bool {
        matches!(url.origin(), url::Origin::Tuple(..)) && url.origin() == self.0
    }

    /// 출처의 루트 URL(`scheme://host[:port]/`). 사이트 첫 화면이나 **Slide**
    /// `Referer`처럼 경로가 없는 주소를 만들 때 쓴다.
    pub fn root_url(&self) -> Url {
        Url::parse(&format!("{}/", self.0.ascii_serialization()))
            .expect("an http(s) origin is always a valid URL")
    }
}

/// 사람이 인증 창에서 받은 **Clearance Session**.
///
/// 쿠키와 그 세션을 받은 WebView2의 User-Agent를 함께 묶는다. 쿠키 이름이나
/// 값은 [`fmt::Debug`]와 어떤 오류 문자열에도 나오지 않는다. 세션은 메모리에만
/// 두며 파일이나 데이터베이스에 저장하지 않는다.
#[derive(Clone, PartialEq, Eq)]
pub struct ClearanceSession {
    /// 이름 순으로 정렬한 `(이름, 값)` 쌍. 순서가 달라도 같은 세션으로 본다.
    cookies: Vec<(String, String)>,
    user_agent: String,
}

impl ClearanceSession {
    /// 쿠키 `(이름, 값)` 쌍과 WebView2 User-Agent로 세션을 만든다.
    pub fn new<I, N, V>(cookies: I, user_agent: impl Into<String>) -> Self
    where
        I: IntoIterator<Item = (N, V)>,
        N: Into<String>,
        V: Into<String>,
    {
        let mut cookies: Vec<(String, String)> = cookies
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        cookies.sort();
        Self {
            cookies,
            user_agent: user_agent.into(),
        }
    }

    /// 붙일 쿠키가 하나라도 있는지. 쿠키가 없는 세션은 세션으로 쓰지 않는다.
    pub fn has_cookies(&self) -> bool {
        !self.cookies.is_empty()
    }

    /// WebView2의 User-Agent. 세션이 있는 동안 요청에 사용한다.
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    /// `Cookie` 헤더 값. 쿠키가 없으면 `None`.
    pub(crate) fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

impl fmt::Debug for ClearanceSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 쿠키 이름과 값은 절대 출력하지 않는다. 개수만 드러낸다.
        f.debug_struct("ClearanceSession")
            .field(
                "cookies",
                &format_args!("<redacted: {}>", self.cookies.len()),
            )
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("valid test URL")
    }

    #[test]
    fn origin_compares_scheme_host_and_port_exactly() {
        let origin = SiteOrigin::from_url(&url("https://hentaipaw.com/articles/1")).unwrap();
        assert!(origin.matches(&url("https://hentaipaw.com/")));
        assert!(origin.matches(&url("https://hentaipaw.com:443/viewer?articleId=1")));
        assert!(origin.matches(&url("https://HENTAIPAW.com/x")));
        assert!(!origin.matches(&url("http://hentaipaw.com/")));
        assert!(!origin.matches(&url("https://cdn.hentaipaw.com/")));
        assert!(!origin.matches(&url("https://hentaipaw.com:8443/")));
        assert!(!origin.matches(&url("https://hentaipaw.com.evil.example/")));
    }

    #[test]
    fn loopback_origin_includes_the_port() {
        let origin = SiteOrigin::from_url(&url("http://127.0.0.1:48777/some/path")).unwrap();
        assert!(origin.matches(&url("http://127.0.0.1:48777/")));
        assert!(!origin.matches(&url("http://127.0.0.1:48778/")));
        assert!(!origin.matches(&url("http://localhost:48777/")));
        assert_eq!(origin.root_url().as_str(), "http://127.0.0.1:48777/");
    }

    #[test]
    fn non_http_origins_are_rejected() {
        for raw in [
            "ftp://example.com/",
            "file:///C:/tmp/x",
            "data:text/plain,hi",
        ] {
            assert!(SiteOrigin::from_url(&url(raw)).is_err(), "{raw}");
        }
    }

    #[test]
    fn session_debug_never_contains_cookie_names_or_values() {
        let session = ClearanceSession::new(
            [
                ("cf_clearance", "super-secret-cookie-value"),
                ("__cf_bm", "another-secret"),
            ],
            "Mozilla/5.0 Test",
        );
        let debug = format!("{session:?}");
        assert!(!debug.contains("cf_clearance"), "{debug}");
        assert!(!debug.contains("super-secret-cookie-value"), "{debug}");
        assert!(!debug.contains("__cf_bm"), "{debug}");
        assert!(!debug.contains("another-secret"), "{debug}");
        assert!(debug.contains("2"), "{debug}");
    }

    #[test]
    fn session_equality_ignores_cookie_pair_order() {
        let a = ClearanceSession::new([("a", "1"), ("b", "2")], "ua");
        let b = ClearanceSession::new([("b", "2"), ("a", "1")], "ua");
        let c = ClearanceSession::new([("a", "1"), ("b", "3")], "ua");
        let d = ClearanceSession::new([("a", "1"), ("b", "2")], "other ua");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    #[test]
    fn cookie_header_is_joined_and_empty_cookies_are_not_a_session() {
        let session = ClearanceSession::new([("b", "2"), ("a", "1")], "ua");
        assert_eq!(session.cookie_header().as_deref(), Some("a=1; b=2"));
        let empty = ClearanceSession::new(Vec::<(String, String)>::new(), "ua");
        assert!(!empty.has_cookies());
        assert_eq!(empty.cookie_header(), None);
    }
}
