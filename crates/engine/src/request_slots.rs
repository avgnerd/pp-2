//! 앱 전체의 동시 요청 자리와 공평한 배정.
//!
//! 모든 종류의 요청(문서, **Slide**, 표지, **Listing**, 언어 알아보기, 보안 인증
//! 확인, 연결 확인)이 같은 자리 한도를 쓴다. 자리가 모자라면 쪽마다 따로 만든
//! 대기열에서 번갈아 하나씩 배정하고, 같은 쪽 안에서는 기다리기 시작한 순서를
//! 지킨다. 표지와 언어 알아보기 요청은 앱 전체 자리와 별도로 각각 동시에 두
//! 개까지만 나가고, 한 작업은 앱 전체 자리와 별도로 동시에 정해진 수의 요청만
//! 나간다.
//!
//! 잠금은 상태를 읽고 쓰는 동안만 잡으며 비동기 대기에 잠금을 쥐지 않는다.
//! 상태가 바뀔 때마다 깨우는 것은 자리를 실제로 배정받은 요청뿐이다.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

/// 표지 요청의 앱 전체 동시 실행 수.
const MAX_CONCURRENT_COVER_REQUESTS: usize = 2;

/// 언어 알아보기 요청의 앱 전체 동시 실행 수.
const MAX_CONCURRENT_RESOLVE_REQUESTS: usize = 2;

/// 자리를 기다리는 쪽. 작업 하나와 **Listing** 읽기 하나가 각각 한 쪽이고,
/// 언어 알아보기 전체, 표지 전체, 인증·연결 확인 전체가 각각 한 쪽이다.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum RequestSide {
    Job(String),
    Listing(String),
    Resolve,
    Cover,
    Check,
}

struct WaitEntry {
    granted: AtomicBool,
    notify: Notify,
}

impl WaitEntry {
    fn new() -> Self {
        Self {
            granted: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }
}

struct SlotState {
    limit: usize,
    job_limit: usize,
    active: usize,
    active_covers: usize,
    active_resolves: usize,
    active_jobs: HashMap<String, usize>,
    /// 쪽마다 기다리기 시작한 순서대로 둔 대기열.
    queues: HashMap<RequestSide, VecDeque<Arc<WaitEntry>>>,
    /// 자리를 배정할 차례가 된 쪽. 대기열이 비면 빠진다.
    rotation: VecDeque<RequestSide>,
}

/// 앱 전체 동시 요청 자리.
pub(crate) struct RequestSlots {
    state: Mutex<SlotState>,
}

/// 처음 시작하는 작업의 첫 요청과 같은 서버로 가는 **Slide**의 전송 차례.
///
/// 등록한 순서대로 티켓을 만들고, 맨 앞 티켓만 요청 자리를 기다릴 수 있다.
/// 맨 앞 요청이 나가거나 그 요청이 전송 전에 끝나면 티켓을 빼고 다음 티켓을
/// 깨운다. 뒤에 선 티켓이 먼저 끝나면 자기 자리만 빼고 순서는 그대로 둔다.
pub(crate) struct FirstRequestOrder {
    state: Mutex<FirstRequestOrderState>,
}

struct FirstRequestOrderState {
    next_ticket: u64,
    queue: VecDeque<Arc<FirstRequestTicket>>,
}

/// 요청 하나에 붙은 차례 표와 완료 신호.
pub(crate) struct FirstRequestTicket {
    order: Arc<FirstRequestOrder>,
    id: u64,
    ready: AtomicBool,
    released: AtomicBool,
    notify: Notify,
}

impl fmt::Debug for FirstRequestTicket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FirstRequestTicket")
            .field("id", &self.id)
            .finish()
    }
}

impl FirstRequestOrder {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FirstRequestOrderState {
                next_ticket: 0,
                queue: VecDeque::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, FirstRequestOrderState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 새 요청의 티켓을 대기열 끝에 넣는다. 대기열이 비어 있으면 바로 맨
    /// 앞이 된다.
    pub(crate) fn register(self: &Arc<Self>) -> Arc<FirstRequestTicket> {
        let mut state = self.lock();
        let id = state.next_ticket;
        state.next_ticket += 1;
        let ready = state.queue.is_empty();
        let ticket = Arc::new(FirstRequestTicket {
            order: Arc::clone(self),
            id,
            ready: AtomicBool::new(ready),
            released: AtomicBool::new(false),
            notify: Notify::new(),
        });
        state.queue.push_back(Arc::clone(&ticket));
        ticket
    }

    fn release(&self, ticket: &FirstRequestTicket) {
        if ticket.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut state = self.lock();
        let Some(position) = state.queue.iter().position(|queued| queued.id == ticket.id) else {
            return;
        };
        let was_front = position == 0;
        state.queue.remove(position);
        if was_front {
            if let Some(next) = state.queue.front() {
                if !next.ready.swap(true, Ordering::AcqRel) {
                    next.notify.notify_one();
                }
            }
        }
    }
}

impl FirstRequestTicket {
    /// 이 티켓의 차례가 될 때까지 기다린다.
    pub(crate) async fn wait_turn(&self) {
        loop {
            if self.ready.load(Ordering::Acquire) {
                return;
            }
            self.notify.notified().await;
        }
    }

    /// 이 요청이 나갔거나 더 이상 나가지 않는다. 한 번만 대기열을 바꾼다.
    pub(crate) fn release(&self) {
        self.order.release(self);
    }
}

/// 요청 하나가 차례 표를 놓치지 않게 쥐는 표. 버리면 남아 있는 티켓을 바로
/// 풀어 다음 요청이 막히지 않게 한다.
pub(crate) struct FirstRequestGuard {
    ticket: Arc<FirstRequestTicket>,
}

impl FirstRequestGuard {
    pub(crate) fn new(ticket: Arc<FirstRequestTicket>) -> Self {
        Self { ticket }
    }

    pub(crate) fn ticket(&self) -> Arc<FirstRequestTicket> {
        Arc::clone(&self.ticket)
    }

    pub(crate) fn release(&self) {
        self.ticket.release();
    }
}

impl Drop for FirstRequestGuard {
    fn drop(&mut self) {
        self.ticket.release();
    }
}

impl RequestSlots {
    pub(crate) fn new(limit: usize, job_limit: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState {
                limit,
                job_limit,
                active: 0,
                active_covers: 0,
                active_resolves: 0,
                active_jobs: HashMap::new(),
                queues: HashMap::new(),
                rotation: VecDeque::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 앱 전체 한도와 작업별 한도를 함께 바꾼다. 둘을 모두 적용한 뒤 한 번만
    /// 배정하므로 중간 상태로 새 한도를 넘는 요청이 나가지 않는다. 올리면 빈
    /// 자리만큼 기다리던 요청을 바로 배정하고, 내려도 이미 나간 요청은 그대로
    /// 두어 끝나면서 새 한도로 줄어든다.
    pub(crate) fn set_limits(&self, limit: usize, job_limit: usize) {
        let mut state = self.lock();
        if state.limit == limit && state.job_limit == job_limit {
            return;
        }
        state.limit = limit;
        state.job_limit = job_limit;
        self.dispatch_locked(&mut state);
    }

    /// 이 쪽의 자리를 하나 기다린다. 순서가 되면 자리 표를 돌려주고, 그 표가
    /// 버려질 때 자리를 놓는다.
    pub(crate) async fn acquire(self: &Arc<Self>, side: RequestSide) -> RequestSlotPermit {
        let entry = Arc::new(WaitEntry::new());
        let mut registration = WaitRegistration {
            slots: Arc::clone(self),
            side: side.clone(),
            entry: Arc::clone(&entry),
            armed: true,
        };
        {
            let mut state = self.lock();
            state.enqueue_locked(side, Arc::clone(&entry));
            self.dispatch_locked(&mut state);
        }
        loop {
            if entry.granted.load(Ordering::Acquire) {
                registration.armed = false;
                return RequestSlotPermit {
                    slots: Arc::clone(self),
                    side: registration.side.clone(),
                };
            }
            entry.notify.notified().await;
        }
    }

    /// 빈 자리가 있으면 차례가 된 쪽부터 하나씩 배정한다. 표지 상한이나
    /// 작업별 한도에 막힌 쪽은 차례를 건너뛰어 다른 쪽이 자리를 쓸 수 있게 한다.
    fn dispatch_locked(&self, state: &mut SlotState) {
        while state.active < state.limit {
            let mut granted = false;
            for _ in 0..state.rotation.len() {
                let side = state
                    .rotation
                    .pop_front()
                    .expect("rotation only holds sides with queued waiters");
                let blocked = match &side {
                    RequestSide::Cover => state.active_covers >= MAX_CONCURRENT_COVER_REQUESTS,
                    RequestSide::Resolve => {
                        state.active_resolves >= MAX_CONCURRENT_RESOLVE_REQUESTS
                    }
                    RequestSide::Job(job) => {
                        state.active_jobs.get(job).copied().unwrap_or(0) >= state.job_limit
                    }
                    RequestSide::Listing(_) | RequestSide::Check => false,
                };
                if blocked {
                    state.rotation.push_back(side);
                    continue;
                }
                let (entry, side_has_more) = {
                    let queue = state
                        .queues
                        .get_mut(&side)
                        .expect("rotation only holds sides with queued waiters");
                    let entry = queue
                        .pop_front()
                        .expect("rotation only holds sides with queued waiters");
                    (entry, !queue.is_empty())
                };
                if !side_has_more {
                    state.queues.remove(&side);
                }
                state.active += 1;
                match &side {
                    RequestSide::Cover => state.active_covers += 1,
                    RequestSide::Resolve => state.active_resolves += 1,
                    RequestSide::Job(job) => {
                        *state.active_jobs.entry(job.clone()).or_insert(0) += 1;
                    }
                    RequestSide::Listing(_) | RequestSide::Check => {}
                }
                entry.granted.store(true, Ordering::Release);
                entry.notify.notify_one();
                if side_has_more {
                    state.rotation.push_back(side);
                }
                granted = true;
                break;
            }
            if !granted {
                break;
            }
        }
    }

    fn release_locked(&self, state: &mut SlotState, side: &RequestSide) {
        state.active -= 1;
        match side {
            RequestSide::Cover => state.active_covers -= 1,
            RequestSide::Resolve => state.active_resolves -= 1,
            RequestSide::Job(job) => {
                let active = state
                    .active_jobs
                    .get_mut(job)
                    .expect("a released job must hold a seat");
                *active -= 1;
                if *active == 0 {
                    state.active_jobs.remove(job);
                }
            }
            RequestSide::Listing(_) | RequestSide::Check => {}
        }
    }
}

impl SlotState {
    fn enqueue_locked(&mut self, side: RequestSide, entry: Arc<WaitEntry>) {
        match self.queues.get_mut(&side) {
            Some(queue) => queue.push_back(entry),
            None => {
                self.queues.insert(side.clone(), VecDeque::from([entry]));
                self.rotation.push_back(side);
            }
        }
    }
}

/// 대기하던 요청이 사라지면(취소·실패·종료) 대기열에서 즉시 빠진다. 배정받은
/// 직후 표를 만들기 전에 사라져도 그 자리를 바로 놓는다.
struct WaitRegistration {
    slots: Arc<RequestSlots>,
    side: RequestSide,
    entry: Arc<WaitEntry>,
    armed: bool,
}

impl Drop for WaitRegistration {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = self.slots.lock();
        if self.entry.granted.load(Ordering::Acquire) {
            self.slots.release_locked(&mut state, &self.side);
            self.slots.dispatch_locked(&mut state);
            return;
        }
        if let Some(queue) = state.queues.get_mut(&self.side) {
            if let Some(position) = queue
                .iter()
                .position(|entry| Arc::ptr_eq(entry, &self.entry))
            {
                queue.remove(position);
            }
            if queue.is_empty() {
                state.queues.remove(&self.side);
                state.rotation.retain(|side| side != &self.side);
            }
        }
    }
}

/// 배정받은 요청 자리 하나. 버리면 자리를 놓고 다음 차례를 배정한다.
pub(crate) struct RequestSlotPermit {
    slots: Arc<RequestSlots>,
    side: RequestSide,
}

impl Drop for RequestSlotPermit {
    fn drop(&mut self) {
        let mut state = self.slots.lock();
        self.slots.release_locked(&mut state, &self.side);
        self.slots.dispatch_locked(&mut state);
    }
}
