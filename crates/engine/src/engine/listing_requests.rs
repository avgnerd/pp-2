use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use url::{form_urlencoded, Url};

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

/// 등록보다 먼저 도착한 **Listing** 취소를 기억해 두는 최대 개수.
///
/// 취소 기록은 일치하는 등록이 오면 소비되고, 넘치면 오래된 것부터 잊는다.
const MAX_REMEMBERED_LISTING_CANCELLATIONS: usize = 64;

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

/// 등록된 **Listing** 요청과 등록 전에 온 취소 기록.
///
/// 활성 요청이 있으면 취소는 그 요청을 바로 깨우고, 없으면 나중에 같은 ID의
/// 등록이 왔을 때 거부하도록 최근 취소 목록에 남긴다.
#[derive(Default)]
pub(super) struct ListingRequests {
    active: HashMap<String, Arc<Attempt>>,
    cancelled: VecDeque<String>,
}

enum ListingRegistration {
    Registered(Option<Arc<Attempt>>),
    Cancelled,
}

impl ListingRequests {
    /// 등록 전에 온 취소가 있으면 그것을 소비하고 거부한다. 없으면 요청을
    /// 등록하고 같은 ID의 이전 요청을 돌려준다.
    fn register(&mut self, request_id: &str, attempt: Arc<Attempt>) -> ListingRegistration {
        if let Some(position) = self
            .cancelled
            .iter()
            .position(|cancelled| cancelled == request_id)
        {
            self.cancelled.remove(position);
            return ListingRegistration::Cancelled;
        }
        ListingRegistration::Registered(self.active.insert(request_id.to_string(), attempt))
    }

    fn finish(&mut self, request_id: &str, attempt: &Arc<Attempt>) {
        if self
            .active
            .get(request_id)
            .is_some_and(|current| Arc::ptr_eq(current, attempt))
        {
            self.active.remove(request_id);
        }
    }

    fn cancel(&mut self, request_id: &str) -> Option<Arc<Attempt>> {
        if let Some(attempt) = self.active.remove(request_id) {
            return Some(attempt);
        }
        if self
            .cancelled
            .iter()
            .any(|cancelled| cancelled == request_id)
        {
            return None;
        }
        if self.cancelled.len() >= MAX_REMEMBERED_LISTING_CANCELLATIONS {
            self.cancelled.pop_front();
        }
        self.cancelled.push_back(request_id.to_string());
        None
    }

    fn cancel_all(&mut self) -> Vec<Arc<Attempt>> {
        self.cancelled.clear();
        self.active.drain().map(|(_, attempt)| attempt).collect()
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
                ListingRegistration::Cancelled => return Err(listing_cancelled_error()),
                ListingRegistration::Registered(previous) => previous,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_requests_keep_cancellations_bounded_and_only_remove_their_own_attempt() {
        let mut requests = ListingRequests::default();

        // 등록 전에 온 취소는 소비될 때까지 기억하고, 소비한 뒤의 새 등록은 막지 않는다.
        assert!(requests.cancel("early").is_none());
        let (early, _early_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&early)),
            ListingRegistration::Cancelled
        ));
        assert!(requests.cancelled.is_empty());
        assert!(!requests.active.contains_key("early"));
        let (first, _first_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&first)),
            ListingRegistration::Registered(None)
        ));

        // 같은 ID의 새 요청은 이전 요청을 취소하고, 이전 요청의 해제는 새 요청을 지우지 않는다.
        let (replacement, _replacement_done) = Attempt::new("early", false);
        let previous = match requests.register("early", Arc::clone(&replacement)) {
            ListingRegistration::Registered(Some(previous)) => previous,
            _ => panic!("expected a replaced listing request"),
        };
        previous.cancel();
        assert!(previous.is_cancelled());
        requests.finish("early", &first);
        assert!(requests
            .active
            .get("early")
            .is_some_and(|current| Arc::ptr_eq(current, &replacement)));
        requests.finish("early", &replacement);
        assert!(!requests.active.contains_key("early"));

        // 활성 요청 취소는 취소 기록을 남기지 않는다.
        let (active, _active_done) = Attempt::new("active", false);
        assert!(matches!(
            requests.register("active", Arc::clone(&active)),
            ListingRegistration::Registered(None)
        ));
        let cancelled = requests
            .cancel("active")
            .expect("an active request is returned for cancellation");
        cancelled.cancel();
        assert!(active.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());

        // 알 수 없는 ID 취소는 상한 안에서만 기억하고 오래된 것부터 잊는다.
        for index in 0..(MAX_REMEMBERED_LISTING_CANCELLATIONS * 2) {
            assert!(requests.cancel(&format!("missing-{index}")).is_none());
        }
        assert_eq!(
            requests.cancelled.len(),
            MAX_REMEMBERED_LISTING_CANCELLATIONS
        );
        assert!(!requests.cancelled.iter().any(|id| id == "missing-0"));
        let oldest_kept = format!("missing-{MAX_REMEMBERED_LISTING_CANCELLATIONS}");
        assert_eq!(
            requests.cancelled.front().map(String::as_str),
            Some(oldest_kept.as_str())
        );
        let newest = format!("missing-{}", MAX_REMEMBERED_LISTING_CANCELLATIONS * 2 - 1);
        assert_eq!(
            requests.cancelled.back().map(String::as_str),
            Some(newest.as_str())
        );

        // 종료는 활성 요청과 취소 기록을 모두 비운다.
        let (last, _last_done) = Attempt::new("last", false);
        assert!(matches!(
            requests.register("last", Arc::clone(&last)),
            ListingRegistration::Registered(None)
        ));
        let attempts = requests.cancel_all();
        assert_eq!(attempts.len(), 1);
        attempts[0].cancel();
        assert!(last.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());
    }
}
