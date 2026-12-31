use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use super::Attempt;

/// 등록보다 먼저 도착한 취소를 기억해 두는 최대 개수.
///
/// 취소 기록은 일치하는 등록이 오면 소비되고, 넘치면 오래된 것부터 잊는다.
const MAX_REMEMBERED_REQUEST_CANCELLATIONS: usize = 64;

/// 등록된 취소 가능 요청과 등록 전에 온 취소 기록.
///
/// 활성 요청이 있으면 취소는 그 요청을 바로 깨우고, 없으면 나중에 같은 ID의
/// 등록이 왔을 때 거부하도록 최근 취소 목록에 남긴다.
#[derive(Default)]
pub(super) struct PendingRequests {
    active: HashMap<String, Arc<Attempt>>,
    cancelled: VecDeque<String>,
}

pub(super) enum PendingRegistration {
    Registered(Option<Arc<Attempt>>),
    Cancelled,
}

impl PendingRequests {
    /// 등록 전에 온 취소가 있으면 그것을 소비하고 거부한다. 없으면 요청을
    /// 등록하고 같은 ID의 이전 요청을 돌려준다.
    pub(super) fn register(
        &mut self,
        request_id: &str,
        attempt: Arc<Attempt>,
    ) -> PendingRegistration {
        if let Some(position) = self
            .cancelled
            .iter()
            .position(|cancelled| cancelled == request_id)
        {
            self.cancelled.remove(position);
            return PendingRegistration::Cancelled;
        }
        PendingRegistration::Registered(self.active.insert(request_id.to_string(), attempt))
    }

    pub(super) fn finish(&mut self, request_id: &str, attempt: &Arc<Attempt>) {
        if self
            .active
            .get(request_id)
            .is_some_and(|current| Arc::ptr_eq(current, attempt))
        {
            self.active.remove(request_id);
        }
    }

    pub(super) fn cancel(&mut self, request_id: &str) -> Option<Arc<Attempt>> {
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
        if self.cancelled.len() >= MAX_REMEMBERED_REQUEST_CANCELLATIONS {
            self.cancelled.pop_front();
        }
        self.cancelled.push_back(request_id.to_string());
        None
    }

    pub(super) fn cancel_all(&mut self) -> Vec<Arc<Attempt>> {
        self.cancelled.clear();
        self.active.drain().map(|(_, attempt)| attempt).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_requests_keep_cancellations_bounded_and_only_remove_their_own_attempt() {
        let mut requests = PendingRequests::default();

        // 등록 전에 온 취소는 소비될 때까지 기억하고, 소비한 뒤의 새 등록은 막지 않는다.
        assert!(requests.cancel("early").is_none());
        let (early, _early_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&early)),
            PendingRegistration::Cancelled
        ));
        assert!(requests.cancelled.is_empty());
        assert!(!requests.active.contains_key("early"));
        let (first, _first_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&first)),
            PendingRegistration::Registered(None)
        ));

        // 같은 ID의 새 요청은 이전 요청을 취소하고, 이전 요청의 해제는 새 요청을 지우지 않는다.
        let (replacement, _replacement_done) = Attempt::new("early", false);
        let previous = match requests.register("early", Arc::clone(&replacement)) {
            PendingRegistration::Registered(Some(previous)) => previous,
            _ => panic!("expected a replaced request"),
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
            PendingRegistration::Registered(None)
        ));
        let cancelled = requests
            .cancel("active")
            .expect("an active request is returned for cancellation");
        cancelled.cancel();
        assert!(active.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());

        // 알 수 없는 ID 취소는 상한 안에서만 기억하고 오래된 것부터 잊는다.
        for index in 0..(MAX_REMEMBERED_REQUEST_CANCELLATIONS * 2) {
            assert!(requests.cancel(&format!("missing-{index}")).is_none());
        }
        assert_eq!(
            requests.cancelled.len(),
            MAX_REMEMBERED_REQUEST_CANCELLATIONS
        );
        assert!(!requests.cancelled.iter().any(|id| id == "missing-0"));
        let oldest_kept = format!("missing-{MAX_REMEMBERED_REQUEST_CANCELLATIONS}");
        assert_eq!(
            requests.cancelled.front().map(String::as_str),
            Some(oldest_kept.as_str())
        );
        let newest = format!("missing-{}", MAX_REMEMBERED_REQUEST_CANCELLATIONS * 2 - 1);
        assert_eq!(
            requests.cancelled.back().map(String::as_str),
            Some(newest.as_str())
        );

        // 종료는 활성 요청과 취소 기록을 모두 비운다.
        let (last, _last_done) = Attempt::new("last", false);
        assert!(matches!(
            requests.register("last", Arc::clone(&last)),
            PendingRegistration::Registered(None)
        ));
        let attempts = requests.cancel_all();
        assert_eq!(attempts.len(), 1);
        attempts[0].cancel();
        assert!(last.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());
    }
}
