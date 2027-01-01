use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::time::Instant;
use url::Url;

use super::{wait_unless_cancelled, Attempt, Inner, JobError, State};
use crate::error::{EngineError, TransportError};
use crate::model::QueueHold;
use crate::request_slots::FirstRequestTicket;
use crate::transport::{
    with_request_tracking, RateLimitWaiter, RequestTracking, ResourceKind, SiteRequest,
    SiteResponse, SiteTransport,
};

/// 요청 제한 대기 등록에서 같은 작업·Listing의 여러 요청을 구분하는 번호.
static NEXT_RATE_LIMIT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// 대기열 보류의 내부 상태.
///
/// 대기 중인 작업은 이 값으로 보류가 풀렸는지, 네트워크 보류의 확인 차례가
/// 되었는지 판단한다. 스냅샷에는 `kind`가 그대로 나간다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ActiveHold {
    /// 보류 인스턴스 번호. 같은 종류의 새 보류와 구분한다.
    serial: u64,
    pub(super) kind: QueueHold,
    /// Network 보류: 다음 연결 확인 요청을 시작할 시각.
    next_probe_at: Instant,
    /// Network 보류: 지금 연결 확인 요청이 진행 중인지.
    probing: bool,
    /// 이 보류를 만든 경로 세대. 경로 전환 정리는 이전 세대의 보류만 지운다.
    route_generation: u64,
}

impl Inner {
    /// 보류가 바뀌면 스냅샷을 발행하고 기다리는 작업에 알린다.
    /// 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn publish_hold_locked(&self, state: &mut State) {
        // 보류가 걸리거나 풀릴 때 이전 다운로드 기간의 속도 추적을 버린다.
        state.speed.clear();
        self.hold_tx.send_replace(state.hold);
        self.hold_present_tx.send_replace(state.hold.is_some());
        self.publish_locked(state);
    }

    /// 새 보류를 계획한다. 이미 보류가 있으면 `None`을 돌려주며, 부른 쪽은
    /// 그 보류에 합류해 함께 기다린다. 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn start_hold_locked(
        &self,
        state: &mut State,
        kind: QueueHold,
        route_generation: u64,
    ) -> Option<ActiveHold> {
        if let Some(existing) = state.hold {
            if existing.route_generation >= route_generation {
                return None;
            }
            // 이전 경로의 보류는 새 경로의 챌린지·연결 실패를 가로채지 않는다.
        }
        state.next_hold_serial += 1;
        let hold = ActiveHold {
            serial: state.next_hold_serial,
            kind,
            next_probe_at: Instant::now() + self.transport.connection_probe_interval(),
            probing: false,
            route_generation,
        };
        state.hold = Some(hold);
        Some(hold)
    }

    /// 사이트 출처의 챌린지로 Clearance 보류를 건다. 이미 보류가 있으면 합류한다.
    ///
    /// `generation`은 요청을 보낼 때의 세션 세대다. 상태 잠금 안에서 지금 세대가
    /// 더 크면 그 사이 새 세션이 설치된 것이므로 보류를 걸지 않고 돌아간다.
    /// 새 보류를 걸었으면 세션 세대가 바뀔 때 보류를 풀 감시자를 띄우고, 셸에
    /// 알려 인증 창을 저절로 한 번 열게 한다(`rejected`면 열지 않는다). 상태
    /// 잠금 안에서 확인한 뒤 취소·중단된 시도는 보류·스냅샷·인증 흐름 없이
    /// [`JobError::Stopped`]로 끝난다. 보류를 건 뒤에는 이 시도가 중단되어도
    /// 인증 창 열기 알림을 끝까지 보낸다.
    async fn report_challenge(
        self: &Arc<Self>,
        attempt: &Attempt,
        challenged_url: Url,
        rejected: bool,
        generation: u64,
    ) -> Result<(), JobError> {
        let created = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if attempt.is_stopped() {
                return Err(JobError::Stopped);
            }
            let status = self.transport.generation_status();
            if status.generation != generation {
                return Ok(());
            }
            let hold = self.start_hold_locked(
                &mut state,
                QueueHold::ClearanceRequired { rejected },
                status.route_start_generation,
            );
            if hold.is_some() {
                self.publish_hold_locked(&mut state);
            }
            hold
        };
        let Some(hold) = created else {
            return Ok(());
        };
        self.spawn_clearance_watcher(hold.serial, hold.route_generation, generation);
        Arc::clone(&self.clearance)
            .challenge_received(challenged_url, rejected, hold.route_generation)
            .await;
        Ok(())
    }

    /// 호스트의 연결 수립 예산이 바닥났을 때 Network 보류를 건다.
    ///
    /// 상태 잠금 안에서 확인한 뒤 취소된 시도는 보류와 스냅샷을 남기지 않고
    /// [`JobError::Stopped`]로 끝난다.
    fn report_connection_exhausted(
        &self,
        attempt: &Attempt,
        generation: u64,
    ) -> Result<(), JobError> {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if attempt.is_stopped() {
            return Err(JobError::Stopped);
        }
        let status = self.transport.generation_status();
        if generation < status.route_start_generation {
            return Ok(());
        }
        if self
            .start_hold_locked(
                &mut state,
                QueueHold::NetworkBlocked,
                status.route_start_generation,
            )
            .is_some()
        {
            self.publish_hold_locked(&mut state);
        }
        Ok(())
    }

    /// 이 번호의 보류를 푼다. 보류가 이미 다른 것으로 바뀌었으면 아무것도 하지 않는다.
    fn finish_hold(&self, serial: u64, route_generation: u64, require_current_route: bool) -> bool {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if state
            .hold
            .as_ref()
            .map(|hold| (hold.serial, hold.route_generation))
            != Some((serial, route_generation))
        {
            return false;
        }
        let current_route = self.transport.generation_status().route_start_generation;
        if (require_current_route && current_route != route_generation)
            || current_route < route_generation
        {
            return false;
        }
        state.hold = None;
        self.publish_hold_locked(&mut state);
        true
    }

    /// 이 세대로 요청이 하나라도 성공했는지.
    fn session_succeeded(&self, generation: u64) -> bool {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .succeeded_generation
            >= generation
    }

    /// 지금 세대로 성공한 요청이 있음을 기록한다. 세대가 바뀐 뒤 도착한 늦은
    /// 성공은 새 세대의 성공으로 치지 않는다.
    fn record_session_success(&self, generation: u64) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if generation != self.transport.generation_status().generation {
            return;
        }
        state.succeeded_generation = state.succeeded_generation.max(generation);
    }

    fn spawn_clearance_watcher(
        self: &Arc<Self>,
        serial: u64,
        route_generation: u64,
        generation: u64,
    ) {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        let handle = tokio::runtime::Handle::current().spawn(watch_clearance_hold(
            Arc::clone(self),
            serial,
            route_generation,
            generation,
        ));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
    }
}

/// 새 세션이 적용될 때까지 기다렸다가 이 번호의 Clearance 보류를 푼다.
/// 보류가 다른 것으로 바뀌었거나 사라졌으면 아무것도 하지 않는다.
async fn watch_clearance_hold(
    inner: Arc<Inner>,
    serial: u64,
    route_generation: u64,
    generation: u64,
) {
    let mut changes = inner.transport.session_changes();
    loop {
        if *changes.borrow_and_update() > generation {
            inner.finish_hold(serial, route_generation, false);
            return;
        }
        let still_current = inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .hold
            .as_ref()
            .is_some_and(|hold| hold.serial == serial);
        if !still_current {
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// 경로가 바뀌었을 때 이전 경로가 만든 보류와 표지 실패 기억만 버린다.
/// 새 경로의 챌린지가 이미 새 보류를 만들었으면 그 보류는 그대로 둔다.
impl Inner {
    pub(super) fn on_network_switched(&self, route_generation: u64) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if state
            .hold
            .as_ref()
            .is_some_and(|hold| hold.route_generation < route_generation)
        {
            state.hold = None;
            state.succeeded_generation = 0;
            self.publish_hold_locked(&mut state);
        }
    }
}

/// 연결 확인 차례를 쥔 동안의 정리 책임.
///
/// 확인이 끝나면 `probing`을 풀어 다음 차례를 알린다. 확인하던 작업이 멈춰
/// 차례를 놓으면 기다리는 다른 작업이 바로 이어서 확인할 수 있게 다음 확인
/// 시각을 앞당긴다.
struct ProbeTurn<'a> {
    inner: &'a Arc<Inner>,
    serial: u64,
    abandoned: bool,
}

impl Drop for ProbeTurn<'_> {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("engine state mutex poisoned");
        let Some(hold) = state.hold.as_mut() else {
            return;
        };
        if hold.serial != self.serial || !hold.probing {
            return;
        }
        hold.probing = false;
        if self.abandoned {
            hold.next_probe_at = Instant::now();
        }
        let hold = *hold;
        self.inner.hold_tx.send_replace(Some(hold));
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending::<()>().await,
    }
}

/// 보류가 풀릴 때까지 기다린다.
///
/// 네트워크 보류 중에는 기다리는 작업 하나가 차례를 맡아 `request`로 연결을
/// 한 번 확인한다. 연결되면 보류를 풀고 돌아간다. 확인하던 작업이 멈추면
/// 차례를 놓아 다른 기다리는 작업이 이어서 확인한다.
async fn wait_for_hold_clear(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    request: &SiteRequest,
) -> Result<(), JobError> {
    enum Turn {
        Cleared,
        Probe(u64, u64),
        Wait(Option<Instant>),
    }

    let mut hold_rx = inner.hold_tx.subscribe();
    loop {
        if attempt.is_stopped() {
            return Err(JobError::Stopped);
        }
        let _ = hold_rx.borrow_and_update();
        let turn = {
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            match state.hold {
                None => Turn::Cleared,
                Some(hold) => match hold.kind {
                    QueueHold::NetworkBlocked
                        if !hold.probing && Instant::now() >= hold.next_probe_at =>
                    {
                        let mut hold = hold;
                        hold.probing = true;
                        hold.next_probe_at =
                            Instant::now() + inner.transport.connection_probe_interval();
                        state.hold = Some(hold);
                        inner.hold_tx.send_replace(Some(hold));
                        Turn::Probe(hold.serial, hold.route_generation)
                    }
                    QueueHold::NetworkBlocked if hold.probing => Turn::Wait(None),
                    QueueHold::NetworkBlocked => Turn::Wait(Some(hold.next_probe_at)),
                    QueueHold::ClearanceRequired { .. } => Turn::Wait(None),
                },
            }
        };
        match turn {
            Turn::Cleared => return Ok(()),
            Turn::Probe(serial, route_generation) => {
                let mut turn_guard = ProbeTurn {
                    inner,
                    serial,
                    abandoned: false,
                };
                let probe_tracking = RequestTracking {
                    // 요청 자체의 대기 등록은 fetch_with_clearance가 쥐고 있다.
                    // 연결 확인은 그 등록을 지우거나 다른 서버로 바꾸지 않는다.
                    waiter: None,
                    waiter_request: 0,
                    hold_gated: false,
                    rate_limit_response_index: 0,
                    response_retry_index: 0,
                    rate_limit_waited: None,
                    first_request: None,
                };
                let connected = tokio::select! {
                    biased;
                    _ = attempt.stopped() => {
                        turn_guard.abandoned = true;
                        return Err(JobError::Stopped);
                    }
                    connected = with_request_tracking(
                        probe_tracking,
                        inner.transport.probe(request.clone()),
                    ) => connected,
                };
                if connected && inner.finish_hold(serial, route_generation, true) {
                    return Ok(());
                }
                // 연결되지 않았다. 차례를 놓고 다음 확인 시각까지 기다린다.
            }
            Turn::Wait(deadline) => {
                tokio::select! {
                    biased;
                    _ = attempt.stopped() => return Err(JobError::Stopped),
                    changed = hold_rx.changed() => {
                        if changed.is_err() {
                            return Ok(());
                        }
                    }
                    _ = wait_until(deadline) => {}
                }
            }
        }
    }
}

/// 이 요청 흐름이 끝날 때(취소·종료 포함) 아직 남아 있는 그 요청의 요청 제한
/// 대기 표시만 지운다. 같은 작업·Listing의 다른 요청의 등록은 남는다. 요청이
/// 실제로 나갈 때는 전송 계층의 `wait_for_gate`가 먼저 지운다.
struct RateLimitWaitRegistration<'a> {
    transport: &'a dyn SiteTransport,
    waiter: RateLimitWaiter,
    request: u64,
}

impl Drop for RateLimitWaitRegistration<'_> {
    fn drop(&mut self) {
        self.transport
            .unregister_rate_limit_waiter(&self.waiter, self.request);
    }
}

/// 요청 하나를 보류 규칙과 함께 수행한다.
///
/// 보류 중에는 새 요청을 보내지 않고 보류가 풀릴 때까지 기다린다. 이미 보낸
/// 요청이 설정된 사이트 출처의 챌린지나 연결 수립 예산 소진으로 끝나면 작업을
/// 실패시키지 않고 보류를 건 뒤(또는 이미 걸린 보류에 합류한 뒤) 보류가 풀리면
/// 같은 요청을 다시 보낸다. 연결 수립 예산을 다 써서 서버에 닿지 못한 요청은
/// 차례 표를 쥔 채 보류를 기다렸다가 보류가 풀리면 같은 차례로 다시 보낸다.
///
/// 챌린지를 받은 URL(리다이렉트 홉이면 그 홉)이 설정된 사이트 출처 밖이면 인증
/// 창으로 풀 수 없으므로 보류를 걸지 않고 지금처럼
/// [`ErrorCode::ChallengeRequired`]로 실패시킨다.
///
/// 이전 세대로 보낸 요청이 늦게 챌린지를 받으면 새 인증을 시작하지 않고 지금
/// 세션으로 다시 보낸다. 같은 세대의 챌린지는 이 요청이 더 이전 세대에서 챌린지를
/// 받은 적이 있거나 지금 세대로 성공한 요청이 없으면(세대 0 제외)
/// `rejected: true` 보류다.
///
/// 응답 시간 초과·`5xx`·`429`는 전송이 정한 대기 시간만큼 기다린 뒤 이 루프가
/// 다시 보낸다. 대기 횟수는 보류를 거쳐도 이어지고, 대기는 취소로 바로 끝난다.
/// 대기가 끝나면 루프 맨 위에서 보류가 풀렸는지 먼저 확인한다.
///
/// 응답 대기·보류 대기·확인 중에 일시정지·취소가 받아들여지면 그 요청을 즉시
/// 버리고 [`JobError::Stopped`]로 끝난다.
pub(super) async fn fetch_with_clearance(
    inner: &Arc<Inner>,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
    attempt: &Arc<Attempt>,
    waiter: RateLimitWaiter,
    first_request: Option<Arc<FirstRequestTicket>>,
) -> Result<SiteResponse, JobError> {
    // 이 요청이 마지막으로 챌린지를 받은 세대.
    let mut challenged_generation: Option<u64> = None;
    // 응답 자동 재시도를 이미 몇 번 했는지. 보류를 거쳐도 유지한다.
    let mut response_retries = 0usize;
    // 이 요청이 받은 429 응답 횟수. `Retry-After`가 없는 429의 10·20·40초
    // 대기 단계에 쓴다.
    let mut rate_limit_responses = 0u32;
    let wait_request = NEXT_RATE_LIMIT_REQUEST.fetch_add(1, Ordering::Relaxed);
    let _rate_limit_wait = RateLimitWaitRegistration {
        transport: inner.transport.as_ref(),
        waiter: waiter.clone(),
        request: wait_request,
    };
    loop {
        inner
            .transport
            .register_rate_limit_waiter(&waiter, wait_request, &request.url);
        wait_for_hold_clear(inner, attempt, &request).await?;
        let tracking = RequestTracking {
            waiter: Some(waiter.clone()),
            waiter_request: wait_request,
            hold_gated: true,
            rate_limit_response_index: rate_limit_responses,
            response_retry_index: response_retries,
            rate_limit_waited: None,
            first_request: first_request.clone(),
        };
        let fetched = wait_unless_cancelled(
            attempt,
            with_request_tracking(tracking, async {
                match request.kind {
                    ResourceKind::Slide => {
                        let inner_for_bytes = Arc::clone(inner);
                        let attempt_for_bytes = Arc::clone(attempt);
                        let on_body_bytes = move |bytes: u64| {
                            inner_for_bytes.record_received_bytes(&attempt_for_bytes, bytes);
                        };
                        inner
                            .transport
                            .fetch_with_progress(request.clone(), &on_body_bytes)
                            .await
                    }
                    // 사이트 문서 요청은 속도에 넣지 않는다.
                    ResourceKind::Document => inner.transport.fetch(request.clone()).await,
                }
            }),
        )
        .await?;
        let status = inner.transport.generation_status();
        let network_changed = fetched.generation < status.route_start_generation;
        if network_changed {
            challenged_generation = None;
        }
        if let Some(ticket) = &first_request {
            // 서버에 닿지 못한 채 끝난 요청은 보류 뒤 같은 요청을 다시 보낸다.
            // 연결 예산 소진 보류에 들어가면서 차례를 넘기면 뒤 요청이 먼저
            // 나갈 수 있으므로 차례를 계속 쥔다.
            if !network_changed
                && !matches!(
                    &fetched.result,
                    Err(TransportError::HoldBlocked
                        | TransportError::ConnectionResetExhausted
                        | TransportError::ProxyBlocked
                        | TransportError::NetworkChanged)
                )
            {
                ticket.release();
            }
        }
        let generation = fetched.generation;
        match fetched.result {
            Ok(response) => {
                inner.record_session_success(generation);
                return Ok(response);
            }
            Err(TransportError::NetworkChanged) => {
                // 경로 전환으로 끊긴 요청이다. 응답 재시도 횟수를 쓰지 않고 새
                // 경로로 다시 보낸다.
                continue;
            }
            Err(TransportError::ChallengeRequired(challenged_url)) => {
                if network_changed {
                    continue;
                }
                let current_status = inner.transport.generation_status();
                if generation < current_status.route_start_generation {
                    challenged_generation = None;
                    continue;
                }
                if !inner.site_origin.matches(&challenged_url) {
                    return Err(transport_engine_error(
                        TransportError::ChallengeRequired(challenged_url),
                        label,
                        slide_index,
                    )
                    .into());
                }
                inner
                    .transport
                    .register_rate_limit_waiter(&waiter, wait_request, &request.url);
                let current = current_status.generation;
                if generation < current {
                    // 이전 세대로 보낸 요청이 늦게 받은 챌린지다. 지금 세션으로
                    // 다시 보낸다.
                    challenged_generation = Some(generation);
                    continue;
                }
                let rejected = challenged_generation.is_some_and(|challenged| {
                    challenged >= current_status.route_start_generation && challenged < current
                }) || (current_status.has_session
                    && !inner.session_succeeded(current));
                challenged_generation = Some(generation);
                inner
                    .report_challenge(attempt, challenged_url, rejected, generation)
                    .await?;
                continue;
            }
            Err(TransportError::ConnectionResetExhausted) => {
                if network_changed {
                    continue;
                }
                // 연결 수립 예산을 다 썼다. 네트워크 보류를 건다.
                inner
                    .transport
                    .register_rate_limit_waiter(&waiter, wait_request, &request.url);
                inner.report_connection_exhausted(attempt, generation)?;
                continue;
            }
            Err(TransportError::ProxyBlocked) => {
                if network_changed {
                    continue;
                }
                inner
                    .transport
                    .register_rate_limit_waiter(&waiter, wait_request, &request.url);
                inner.report_connection_exhausted(attempt, generation)?;
                continue;
            }
            Err(TransportError::HoldBlocked) => {
                // 새 전송 직전에 보류가 걸렸다. 루프 맨 위에서 보류를 기다린
                // 뒤 같은 요청을 다시 보낸다. 응답 재시도 횟수는 늘지 않는다.
                continue;
            }
            Err(error @ TransportError::RateLimited { .. }) => {
                if network_changed {
                    continue;
                }
                if inner
                    .transport
                    .response_retry_delay(response_retries, &error)
                    .is_none()
                {
                    return Err(transport_engine_error(error, label, slide_index).into());
                }
                response_retries += 1;
                // 서버 대기는 429 응답을 받은 전송이 이미 기록했다. 루프
                // 맨 위에서 같은 서버 대기와 보류가 모두 풀린 뒤 다시 보낸다.
                rate_limit_responses = rate_limit_responses.saturating_add(1);
                continue;
            }
            Err(error) => {
                if network_changed {
                    continue;
                }
                let Some(delay) = inner
                    .transport
                    .response_retry_delay(response_retries, &error)
                else {
                    return Err(transport_engine_error(error, label, slide_index).into());
                };
                response_retries += 1;
                wait_unless_cancelled(attempt, tokio::time::sleep(delay)).await?;
                continue;
            }
        }
    }
}

fn transport_engine_error(
    error: TransportError,
    label: &str,
    slide_index: Option<u32>,
) -> EngineError {
    error
        .into_engine_error(label)
        .with_optional_slide_index(slide_index)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::error::ErrorCode;

    use super::*;

    #[test]
    fn transport_engine_error_delegates_to_the_shared_mapping_and_adds_slide_index() {
        let slide_url = "https://cdn.example/2.webp";
        let error = transport_engine_error(
            TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(9)),
            },
            &format!("Slide 2 ({slide_url})"),
            Some(2),
        );
        assert_eq!(error.code, ErrorCode::RateLimited);
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after_seconds, Some(9));
        assert_eq!(error.slide_index, Some(2));
        assert_eq!(
            error.message,
            format!(
                "The site rate-limited the request for the Slide 2 ({slide_url}) (HTTP 429; retry after 9s)."
            )
        );

        let document = transport_engine_error(TransportError::NotFound, "Article page", None);
        assert_eq!(document.code, ErrorCode::NotFound);
        assert_eq!(document.status, Some(404));
        assert_eq!(document.slide_index, None);
        assert_eq!(
            document.message,
            "The Article page was not found (HTTP 404)."
        );
    }
}
