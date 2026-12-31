use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use url::{form_urlencoded, Url};

use super::pending_requests::PendingRegistration;
use super::requests::fetch_with_clearance;
use super::{
    decode_html, shutting_down_error, site_layout_job_error, Attempt, DownloaderEngine, Inner,
    JobError,
};
use crate::error::{EngineError, ErrorCode};
use crate::intake::recognized_listing;
use crate::listing::parse_listing;
use crate::model::{ListingCandidate, ListingPage};
use crate::storage;
use crate::transport::{RateLimitWaiter, SiteRequest};

/// **Listing** 요청 등록을 지운다. 같은 `request_id`의 새 요청이 이미 자리를
/// 차지했으면 그대로 둔다.
struct ListingRequestGuard {
    inner: Arc<Inner>,
    request_id: String,
    attempt: Arc<Attempt>,
}

impl Drop for ListingRequestGuard {
    fn drop(&mut self) {
        self.inner
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
            .finish(&self.request_id, &self.attempt);
    }
}

impl DownloaderEngine {
    /// 한 쪽 **Listing** 문서를 읽어 **Listing Candidate**를 돌려준다.
    ///
    /// #13이 인식하는 설정 사이트의 **Listing** URL만 받는다. 챌린지나 연결
    /// 실패는 다운로드와 같은 보류를 쓰고, 보류가 풀리면 이어서 읽는다.
    /// 결과가 없는 목록은 빈 `candidates`이고, 구조가 바뀐 경우는
    /// `site_layout_changed`다. `request_id`는 화면이 정하며 `cancel_listing`
    /// 으로 바로 그만둘 수 있다. `snapshot`은 `completed`·`active`를 판정한
    /// 시점의 엔진 상태이며, 이 호출이 새 스냅샷을 발행하거나 revision을 올리지
    /// 않는다.
    ///
    /// `page`를 주면 제출한 **Listing** 주소의 경로와 `page`가 아닌 쿼리를 그대로
    /// 둔 채 쪽 번호만 바꿔 읽는다. 주지 않으면 제출한 주소를 그대로 읽는다.
    pub async fn load_listing(
        &self,
        url: &str,
        request_id: &str,
        page: Option<u32>,
    ) -> Result<ListingPage, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let listing = recognized_listing(url, self.inner.config.site_base_url())
            .ok_or_else(listing_url_error)?;
        let page_number = page.or_else(|| submitted_page_number(&listing.url));
        let request_url_string = match page {
            Some(page) => listing_url_with_page(&listing.url, page),
            None => listing.url.clone(),
        };
        let request_url = Url::parse(&request_url_string).map_err(|_| listing_url_error())?;
        let (attempt, _worker_done) = Attempt::new(request_id, false);
        let previous = {
            let mut requests = self
                .inner
                .listing_requests
                .lock()
                .expect("listing requests mutex poisoned");
            if self.inner.shutdown_requested.load(Ordering::SeqCst)
                || self.inner.shutting_down.load(Ordering::SeqCst)
            {
                return Err(shutting_down_error());
            }
            match requests.register(request_id, Arc::clone(&attempt)) {
                PendingRegistration::Cancelled => return Err(listing_cancelled_error()),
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
        let _registration = ListingRequestGuard {
            inner: Arc::clone(&self.inner),
            request_id: request_id.to_string(),
            attempt: Arc::clone(&attempt),
        };
        let response = fetch_with_clearance(
            &self.inner,
            SiteRequest::document(request_url),
            "Listing page",
            None,
            &attempt,
            RateLimitWaiter::Listing(request_id.to_string()),
            None,
        )
        .await
        .map_err(listing_fetch_error)?;
        if attempt.is_cancelled() {
            return Err(listing_cancelled_error());
        }
        let html = decode_html(&response.bytes, "Listing page")?;
        let parsed = parse_listing(&html, &response.final_url, listing.kind)
            .map_err(site_layout_job_error)?;
        let article_ids = parsed
            .candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>();
        let has_next = parsed.has_next;
        let parsed = parsed.candidates;
        let (candidates, snapshot) = self
            .inner
            .run_db_op({
                let attempt = Arc::clone(&attempt);
                move |inner| {
                    let connection = inner.db.lock();
                    let completed = if article_ids.is_empty() {
                        HashSet::new()
                    } else {
                        storage::read_completed_history_for_articles(
                            &connection,
                            inner.db.path(),
                            &article_ids,
                        )?
                        .into_iter()
                        .map(|record| record.article_id)
                        .collect::<HashSet<_>>()
                    };
                    let mut state = inner.state.lock().expect("engine state mutex poisoned");
                    if attempt.is_cancelled() {
                        return Err(listing_cancelled_error());
                    }
                    for candidate in &parsed {
                        if let Some(cover_url) = &candidate.cover_url {
                            state
                                .listing_covers
                                .insert(candidate.article_id, cover_url.clone());
                        }
                    }
                    let active = state
                        .jobs
                        .iter()
                        .filter(|job| !job.status.is_terminal())
                        .map(|job| job.article_id)
                        .collect::<HashSet<_>>();
                    let candidates = parsed
                        .into_iter()
                        .map(|candidate| ListingCandidate {
                            article_id: candidate.article_id,
                            title: candidate.title,
                            language: candidate.language,
                            completed: completed.contains(&candidate.article_id),
                            active: active.contains(&candidate.article_id),
                        })
                        .collect::<Vec<_>>();
                    let snapshot = inner.snapshot_locked(&mut state);
                    Ok((candidates, snapshot))
                }
            })
            .await?;
        Ok(ListingPage {
            kind: listing.kind,
            url: listing.url,
            page: page_number,
            has_next,
            candidates,
            snapshot,
        })
    }

    /// 진행 중이거나 보류를 기다리는 **Listing** 요청을 바로 그만둔다.
    ///
    /// 아직 등록되지 않은 요청의 취소도 기억해 두었다가 뒤에 온 같은
    /// `request_id`의 `load_listing`을 거부한다.
    pub fn cancel_listing(&self, request_id: &str) {
        let attempt = self
            .inner
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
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
    pub(super) fn cancel_listing_requests(&self) {
        let attempts = self
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
            .cancel_all();
        let _state = self.state.lock().expect("engine state mutex poisoned");
        for attempt in attempts {
            attempt.cancel();
        }
    }
}

fn listing_cancelled_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The Listing request was cancelled.",
    )
}

/// 제출한 **Listing** 주소에서 지금 읽는 쪽 번호를 정한다.
///
/// 쪽 번호가 없으면 첫 쪽(`1`)이고, 읽을 수 없거나 `u32` 범위를 넘으면 `None`이다.
fn submitted_page_number(url: &str) -> Option<u32> {
    let url = Url::parse(url).ok()?;
    match url.query_pairs().find(|(key, _)| key == "page") {
        Some((_, value)) => value.parse::<u32>().ok(),
        None => Some(1),
    }
}

/// 제출한 **Listing** 주소의 경로와 다른 쿼리는 그대로 두고 쪽 번호만 바꾼다.
/// `page` 키는 [`submitted_page_number`]처럼 인코딩을 풀어서 알아본다.
fn listing_url_with_page(url: &str, page: u32) -> String {
    let page_parameter = format!("page={page}");
    let Some((base, query)) = url.split_once('?') else {
        return format!("{url}?{page_parameter}");
    };
    let mut replaced = false;
    let parameters = query
        .split('&')
        .map(|parameter| {
            if is_page_parameter(parameter) {
                replaced = true;
                page_parameter.as_str()
            } else {
                parameter
            }
        })
        .collect::<Vec<_>>();
    if replaced {
        format!("{base}?{}", parameters.join("&"))
    } else {
        format!("{base}?{query}&{page_parameter}")
    }
}

fn is_page_parameter(parameter: &str) -> bool {
    let key = parameter.split_once('=').map_or(parameter, |(key, _)| key);
    form_urlencoded::parse(key.as_bytes())
        .next()
        .is_some_and(|(key, _)| key == "page")
}

fn listing_url_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The requested URL is not a supported Listing URL on the configured site.",
    )
}

fn listing_fetch_error(error: JobError) -> EngineError {
    match error {
        JobError::Stopped => listing_cancelled_error(),
        JobError::Failed(error) => error,
    }
}
