use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::pending_requests::PendingRegistration;
use super::requests::fetch_with_clearance;
use super::{
    configuration_error, decode_html, shutting_down_error, site_layout_job_error, Attempt,
    DownloaderEngine, Inner, JobError,
};
use crate::article::parse_article_metadata;
use crate::error::{EngineError, ErrorCode};
use crate::model::Language;
use crate::transport::{RateLimitWaiter, SiteRequest};

/// 언어 알아보기 요청 등록을 지운다. 같은 `request_id`의 새 요청이 이미 자리를
/// 차지했으면 그대로 둔다.
struct LanguageRequestGuard {
    inner: Arc<Inner>,
    request_id: String,
    attempt: Arc<Attempt>,
}

impl Drop for LanguageRequestGuard {
    fn drop(&mut self) {
        self.inner
            .language_requests
            .lock()
            .expect("language requests mutex poisoned")
            .finish(&self.request_id, &self.attempt);
    }
}

impl DownloaderEngine {
    /// 작품 하나의 **Article** 문서를 읽어 언어를 돌려준다.
    ///
    /// 문서에 언어가 없으면 실패가 아니라 [`Language::Missing`]이다. `request_id`는
    /// 화면이 정하며 `cancel_resolve_language`로 바로 그만둘 수 있다. 읽은
    /// 메타데이터는 한 시간 동안 다시 쓴다.
    pub async fn resolve_language(
        &self,
        article_id: u64,
        request_id: &str,
    ) -> Result<Language, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let (attempt, _worker_done) = Attempt::new(request_id, false);
        let previous = {
            let mut requests = self
                .inner
                .language_requests
                .lock()
                .expect("language requests mutex poisoned");
            if self.inner.shutdown_requested.load(Ordering::SeqCst)
                || self.inner.shutting_down.load(Ordering::SeqCst)
            {
                return Err(shutting_down_error());
            }
            match requests.register(request_id, Arc::clone(&attempt)) {
                PendingRegistration::Cancelled => return Err(language_cancelled_error()),
                PendingRegistration::Registered(previous) => previous,
            }
        };
        if let Some(previous) = previous {
            let _state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            previous.cancel();
        }
        let _registration = LanguageRequestGuard {
            inner: Arc::clone(&self.inner),
            request_id: request_id.to_string(),
            attempt: Arc::clone(&attempt),
        };
        if let Some(metadata) = self.inner.article_cache.get(article_id) {
            if attempt.is_cancelled() {
                return Err(language_cancelled_error());
            }
            return Ok(metadata.language);
        }
        let article_url = self
            .inner
            .article_url(article_id)
            .map_err(configuration_error)?;
        let response = fetch_with_clearance(
            &self.inner,
            SiteRequest::document(article_url),
            "Article page",
            None,
            &attempt,
            RateLimitWaiter::Resolve(request_id.to_string()),
            None,
        )
        .await
        .map_err(language_fetch_error)?;
        if attempt.is_cancelled() {
            return Err(language_cancelled_error());
        }
        let html = decode_html(&response.bytes, "Article page")?;
        let metadata = parse_article_metadata(&html, article_id, &response.final_url)
            .map_err(site_layout_job_error)?;
        if attempt.is_cancelled() {
            return Err(language_cancelled_error());
        }
        let language = metadata.language.clone();
        self.inner.article_cache.insert(article_id, metadata);
        Ok(language)
    }

    /// 진행 중이거나 보류·요청 제한 대기를 기다리는 언어 알아보기 요청을 바로
    /// 그만둔다. 아직 등록되지 않은 요청의 취소도 기억해 둔다.
    pub fn cancel_resolve_language(&self, request_id: &str) {
        let attempt = self
            .inner
            .language_requests
            .lock()
            .expect("language requests mutex poisoned")
            .cancel(request_id);
        if let Some(attempt) = attempt {
            let _state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            attempt.cancel();
        }
    }
}

impl Inner {
    pub(super) fn cancel_language_requests(&self) {
        let attempts = self
            .language_requests
            .lock()
            .expect("language requests mutex poisoned")
            .cancel_all();
        let _state = self.state.lock().expect("engine state mutex poisoned");
        for attempt in attempts {
            attempt.cancel();
        }
    }
}

fn language_cancelled_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The language resolution request was cancelled.",
    )
}

fn language_fetch_error(error: JobError) -> EngineError {
    match error {
        JobError::Stopped => language_cancelled_error(),
        JobError::Failed(error) => error,
    }
}
