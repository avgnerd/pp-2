//! Clearance 상태 기계 — 셸의 순수 상태·revision·단일 비행 확인 로직.
//!
//! Tauri 런타임, WebView2, 창 생성에 의존하지 않는다. 셸은 이 모듈이 돌려주는
//! 요청(창 열기, 확인 시작, 창 닫기)을 실행하고 결과를 다시 넘긴다. 쿠키 원문은
//! `Debug`, 오류 메시지, 직렬화 어디에도 드러나지 않으며 화면에는
//! [`ClearanceStatus`]만 나간다.
//!
//! 흐름 요약:
//!
//! 1. 챌린지를 받으면 [`ClearanceMachine::challenge_received`]가 챌린지 URL을
//!    pending으로 기록하고 `required`로 전이한다. 창이 열려 있거나
//!    `verifying`·`checking`이면 이벤트를 완전히 무시한다.
//! 2. 창 열기는 [`ClearanceMachine::begin_open`] → (셸이 창 생성) →
//!    [`ClearanceMachine::window_opened`] 또는 [`ClearanceMachine::open_failed`]
//!    순서다. 창을 만들지 못하면 상태와 revision은 변하지 않는다.
//! 3. PageLoad Finished 때 [`ClearanceMachine::page_load_observed`]는
//!    `cf_clearance`가 새로 생기거나 값이 바뀐 경우에만 확인을 시작한다.
//!    확인은 한 번에 하나만 돌고, 그 사이 새 후보가 오면 이전 결과는 무효가 된다.
//! 4. 사용자가 창을 닫으면 [`ClearanceMachine::close_requested`] →
//!    [`ClearanceMachine::finalize_close`] → 필요하면 최종 확인 한 번 →
//!    [`ClearanceMachine::check_finished`]의 `close_window`에 따라 창을 닫는다.
//! 5. 창이 실제로 사라지면 [`ClearanceMachine::window_closed`](정상) 또는
//!    [`ClearanceMachine::window_destroyed`](예상 밖 파괴)로 정리한다.

use std::fmt;

use hentaipaw_engine::{ClearanceSession, EngineError, ErrorCode, TransportError, Url};
use serde::{Deserialize, Serialize};

/// `ClearanceStatus.state`의 값. JSON에서는 소문자 문자열이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearanceState {
    Idle,
    Required,
    Verifying,
    Checking,
    Ready,
    Failed,
}

/// 화면에 보내는 Clearance 상태.
///
/// `revision`은 `state`나 `error`가 실제로 바뀔 때만 증가한다. `error`는
/// `state == failed`일 때만 존재하며 그 밖의 상태에서는 직렬화되지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearanceStatus {
    pub revision: u64,
    pub state: ClearanceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<EngineError>,
}

impl ClearanceStatus {
    /// 앱을 켠 직후의 상태: revision 0, `idle`, 오류 없음.
    pub fn initial() -> Self {
        Self {
            revision: 0,
            state: ClearanceState::Idle,
            error: None,
        }
    }
}

/// 창을 열어 달라는 요청의 결과.
///
/// `begin_open`은 상태를 바꾸지 않는다. `Create`를 받으면 셸이 데이터 폴더와
/// 창을 만든 뒤 성공했을 때만 `window_opened`를, 실패했을 때는 `open_failed`를
/// 호출한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRequest {
    /// 창이 이미 열려 있다. 새 상태 변화 없이 기존 창을 앞으로 가져오기만 한다.
    FocusExisting,
    /// 이 URL로 창을 만들어야 한다. `auto_close`는 챌린지 때문에 연 창인지다.
    Create { url: Url, auto_close: bool },
}

/// PageLoad Finished 또는 닫기 직전에 WebView2에서 읽은 쿠키+UA 관찰값.
///
/// `cf_clearance`는 쿠키 쌍에서 찾은 그 쿠키의 값이다. `Debug`는 쿠키 이름과
/// 값을 드러내지 않는다.
#[derive(Clone)]
pub struct ObservedSession {
    session: ClearanceSession,
    cf_clearance: Option<String>,
}

impl ObservedSession {
    /// 이미 만든 후보 세션과, 쿠키에서 추출한 `cf_clearance` 값을 그대로 넘긴다.
    ///
    /// 테스트 전용 생성자다. 생산 코드는 [`Self::from_cookies`]로 쿠키 쌍과
    /// `cf_clearance` 값이 어긋나지 않게 만든다.
    #[cfg(test)]
    pub fn new(session: ClearanceSession, cf_clearance: Option<String>) -> Self {
        Self {
            session,
            cf_clearance,
        }
    }

    /// 쿠키 `(이름, 값)` 쌍과 WebView2 User-Agent로 관찰값을 만든다.
    ///
    /// `cf_clearance` 값은 같은 쿠키 쌍에서 자동으로 찾는다. 쿠키가 하나도 없으면
    /// `None`을 돌려준다(확인할 세션 없음).
    pub fn from_cookies(cookies: &[(String, String)], user_agent: &str) -> Option<Self> {
        if cookies.is_empty() {
            return None;
        }
        let cf_clearance = cf_clearance_from_cookies(cookies);
        Some(Self {
            session: ClearanceSession::new(cookies.to_vec(), user_agent),
            cf_clearance,
        })
    }

    /// 이 관찰값의 후보 세션.
    #[cfg(test)]
    pub fn session(&self) -> &ClearanceSession {
        &self.session
    }

    /// 관찰한 `cf_clearance` 값. 없으면 `None`.
    #[cfg(test)]
    pub fn cf_clearance(&self) -> Option<&str> {
        self.cf_clearance.as_deref()
    }
}

impl fmt::Debug for ObservedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObservedSession")
            .field("session", &self.session)
            // 쿠키 이름과 값을 드러내지 않는다. 존재 여부만 보여 준다.
            .field("clearance_cookie_observed", &self.cf_clearance.is_some())
            .finish()
    }
}

/// 쿠키 쌍에서 `cf_clearance` 값을 찾는다.
///
/// 같은 이름의 쿠키가 여러 개면 값을 정렬해 합친다(순서에 흔들리지 않게).
fn cf_clearance_from_cookies(cookies: &[(String, String)]) -> Option<String> {
    let mut values: Vec<&str> = cookies
        .iter()
        .filter(|(name, _)| name == "cf_clearance")
        .map(|(_, value)| value.as_str())
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    values.dedup();
    Some(values.join("\u{1f}"))
}

/// `page_load_observed`의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageLoadOutcome {
    /// 창이 닫혀 있거나 닫기·자동 닫힘 처리가 진행 중이라 관찰을 무시했다.
    Ignored,
    /// `cf_clearance`가 없거나 지난 관찰값과 같거나, 후보 세션이 마지막으로 통과한
    /// 세션과 같아 확인하지 않았다(관찰값만 기록).
    NoCheck,
    /// 이미 확인이 진행 중이다. 최신 후보를 대기열에 두었고 진행 중이던 확인의
    /// 결과는 무효가 된다. 셸은 새 확인을 시작하지 말고 기다린다.
    Queued { status: ClearanceStatus },
    /// 확인을 시작한다. 셸은 `session`과 `verify_url`로 다운로드용 연결을 확인하고
    /// 결과를 `check_finished(check_id, result)`로 넘긴다.
    StartCheck {
        check_id: u64,
        session: ClearanceSession,
        verify_url: Url,
        status: ClearanceStatus,
    },
}

/// `close_requested`의 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseRequestOutcome {
    /// 지금 창을 닫아도 된다(챌린지로 연 창의 자동 닫힘 통과 직후, 또는 이미 창이
    /// 없다). 추가 확인은 없다.
    AllowClose,
    /// 이미 닫기 처리가 진행 중이다. `prevent_close`로 닫힘을 막고 기다린다.
    Wait,
    /// 닫기 처리를 시작했다. 셸은 `prevent_close`한 뒤 쿠키+UA를 읽어
    /// `finalize_close(observation)`을 호출한다. 상태와 revision은 아직 변하지 않았다.
    ReadFinalSession,
}

/// `finalize_close`의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// 최종 확인 없이 지금 창을 닫는다. `status`는 갱신된 현재 상태다.
    CloseNow { status: ClearanceStatus },
    /// 최종 확인을 시작한다. 셸은 이 확인 결과를 `check_finished`로 넘기고,
    /// 그 결과의 `close_window`에 따라 창을 닫는다.
    StartCheck {
        check_id: u64,
        session: ClearanceSession,
        verify_url: Url,
        status: ClearanceStatus,
    },
    /// 이미 최종 확인이 진행 중이라 중복 호출을 무시했다. `prevent_close`를 유지한다.
    Wait { status: ClearanceStatus },
}

/// `check_finished` 뒤에 셸이 할 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub status: ClearanceStatus,
    /// true면 지금 인증 창을 닫는다(자동 닫힘 통과, 또는 최종 확인 결과 양쪽).
    /// 최종 확인은 실패해도 창을 닫는다.
    pub close_window: bool,
    /// 이 `close_window`가 챌린지 때문에 연 창의 자동 닫힘인지.
    pub auto_close: bool,
    /// Some이면 대기 중이던 최신 후보로 다음 확인을 즉시 시작한다. 이전 확인의
    /// 결과는 무시됐다. 셸은 이 `check_id`로 다시 확인하고 `check_finished`를 부른다.
    pub next_check: Option<NextCheck>,
}

/// 대기 중이던 최신 후보로 시작하는 다음 확인.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextCheck {
    pub check_id: u64,
    pub session: ClearanceSession,
    pub verify_url: Url,
}

/// 창이 열려 있는 동안의 닫기 단계.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosePhase {
    /// 평소 상태. 페이지 로드 관찰과 페이지 로드 확인을 받는다.
    Open,
    /// `close_requested`를 받고 셸이 최종 쿠키+UA를 읽는 중.
    AwaitingFinalObservation,
    /// 최종 확인 한 번이 진행 중이다.
    FinalCheckPending,
    /// 최종 결과를 적용했거나 자동 닫힘 통과 직후다. 다음 `close_requested`는
    /// 추가 확인 없이 `AllowClose`다.
    CloseNow,
}

/// `window_opened` 시점에 저장하는 "창을 열기 전" 스냅샷.
#[derive(Clone)]
struct BeforeOpen {
    state: ClearanceState,
    error: Option<EngineError>,
    pending_challenge_url: Option<Url>,
}

/// `begin_open`과 `window_opened` 사이에 들고 있는 계획.
struct PendingOpen {
    url: Url,
    auto_close: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckKind {
    PageLoad,
    Final,
}

/// 진행 중인 확인 하나.
struct ActiveCheck {
    id: u64,
    session: ClearanceSession,
    /// 후보 쿠키에 `cf_clearance`가 있었는지. 최종 확인의 ChallengeRequired 분기에 쓴다.
    cf_clearance_present: bool,
    kind: CheckKind,
}

/// 확인이 진행 중일 때 도착한 최신 후보.
struct QueuedCheck {
    session: ClearanceSession,
}

/// Clearance 상태 기계.
///
/// 셸의 단일 뮤텍스 아래에서 동기적으로 호출하는 것을 전제로 한다. 모든 메서드는
/// `&mut self`이며, 상태가 실제로 바뀔 때만 revision이 증가한다.
pub struct ClearanceMachine {
    status: ClearanceStatus,
    site_home: Url,
    pending_challenge_url: Option<Url>,
    window_open: bool,
    auto_close: bool,
    verification_url: Option<Url>,
    last_verified: Option<ClearanceSession>,
    last_seen_cf_clearance: Option<String>,
    before_open: Option<BeforeOpen>,
    pending_open: Option<PendingOpen>,
    active_check: Option<ActiveCheck>,
    queued_check: Option<QueuedCheck>,
    next_check_id: u64,
    phase: ClosePhase,
}

impl ClearanceMachine {
    /// `site_home`은 챌린지 없이 창을 열 때 쓸 사이트 첫 화면 URL이다.
    /// 초기 상태는 revision 0, `idle`, 오류 없음이다.
    pub fn new(site_home: Url) -> Self {
        Self {
            status: ClearanceStatus::initial(),
            site_home,
            pending_challenge_url: None,
            window_open: false,
            auto_close: false,
            verification_url: None,
            last_verified: None,
            last_seen_cf_clearance: None,
            before_open: None,
            pending_open: None,
            active_check: None,
            queued_check: None,
            next_check_id: 0,
            phase: ClosePhase::Open,
        }
    }

    /// 현재 상태의 복제. 호출 전후의 `revision`을 비교해 `clearance-changed` 발행
    /// 여부를 정한다.
    pub fn status(&self) -> ClearanceStatus {
        self.status.clone()
    }

    /// 인증 창이 열려 있는지.
    pub fn window_is_open(&self) -> bool {
        self.window_open
    }

    /// 현재(또는 마지막으로 연) 창이 챌린지 때문에 열렸는지.
    ///
    /// 상태 전이의 근거를 테스트에서 확인하는 관찰용 접근자다. 셸은
    /// [`CheckOutcome::auto_close`]를 쓴다.
    #[cfg(test)]
    pub fn auto_close(&self) -> bool {
        self.auto_close
    }

    /// 챌린지를 받아 기록해 둔 URL. 통과하면 지워진다.
    ///
    /// 테스트에서 내부 불변을 확인하는 관찰용 접근자다. 셸은 이 값을 직접 쓰지 않고
    /// [`Self::begin_open`]이 계산한 대상을 쓴다.
    #[cfg(test)]
    pub fn pending_challenge_url(&self) -> Option<&Url> {
        self.pending_challenge_url.as_ref()
    }

    /// 창을 열 때 기억한 검증 URL. 모든 확인은 이 URL로 한다.
    pub fn verification_url(&self) -> Option<&Url> {
        self.verification_url.as_ref()
    }

    /// 마지막으로 통과한 세션.
    ///
    /// 테스트에서 세션 보존/교체를 확인하는 관찰용 접근자다.
    #[cfg(test)]
    pub fn last_verified_session(&self) -> Option<&ClearanceSession> {
        self.last_verified.as_ref()
    }

    /// `ClearanceProvider`가 받은 챌린지 URL을 기록한다.
    ///
    /// 창이 열려 있거나 상태가 `verifying`·`checking`이면 이벤트를 완전히 무시한다.
    /// 그 밖에는 pending URL을 이 URL로 바꾸고 `required`(오류 없음)로 전이한다.
    /// 이미 `required`이고 오류가 없으면 URL만 갱신하며 revision은 올리지 않는다.
    pub fn challenge_received(&mut self, challenged_url: Url) -> ClearanceStatus {
        if self.window_open
            || matches!(
                self.status.state,
                ClearanceState::Verifying | ClearanceState::Checking
            )
        {
            return self.status.clone();
        }
        self.pending_challenge_url = Some(challenged_url);
        self.set_status(ClearanceState::Required, None);
        self.status.clone()
    }

    /// 창 열기를 계획한다. **상태와 revision은 바꾸지 않는다.**
    ///
    /// 이미 창이 열려 있으면 [`OpenRequest::FocusExisting`]을 돌려준다. 그 밖에는
    /// 대상 URL(pending 챌린지 URL, 없으면 사이트 첫 화면)과 `auto_close`(챌린지
    /// 때문에 여는지)를 계산해 [`OpenRequest::Create`]로 돌려준다. 셸은 창 생성에
    /// 성공하면 [`Self::window_opened`]를, 실패하면 [`Self::open_failed`]를 부른다.
    pub fn begin_open(&mut self) -> OpenRequest {
        if self.window_open {
            return OpenRequest::FocusExisting;
        }
        let url = self
            .pending_challenge_url
            .clone()
            .unwrap_or_else(|| self.site_home.clone());
        let auto_close = self.pending_challenge_url.is_some();
        self.pending_open = Some(PendingOpen {
            url: url.clone(),
            auto_close,
        });
        OpenRequest::Create { url, auto_close }
    }

    /// 창 생성이 성공한 뒤에만 호출한다.
    ///
    /// 직전 상태(state+error)와 pending URL을 "창을 열기 전" 스냅샷으로 저장하고,
    /// `cf_clearance` 관찰값을 초기화한 뒤 `verifying`(오류 없음)으로 전이한다.
    /// 단, 창이 닫힌 `checking` 상태에서 새 창을 연 경우에는 진행 중인 확인 결과를
    /// 그대로 적용하기 위해 `checking`을 유지한다.
    pub fn window_opened(&mut self) -> ClearanceStatus {
        let Some(plan) = self.pending_open.take() else {
            return self.status.clone();
        };
        let was_checking = self.status.state == ClearanceState::Checking;
        if !was_checking {
            self.before_open = Some(BeforeOpen {
                state: self.status.state,
                error: self.status.error.clone(),
                pending_challenge_url: self.pending_challenge_url.clone(),
            });
        }
        self.window_open = true;
        self.auto_close = plan.auto_close;
        self.verification_url = Some(plan.url);
        self.last_seen_cf_clearance = None;
        if was_checking {
            // 진행 중인 확인 결과를 그대로 적용한다. 닫기 최종 확인 중이었다면
            // phase도 유지해 결과 뒤 창을 닫게 한다.
            self.status.clone()
        } else {
            self.phase = ClosePhase::Open;
            self.set_status(ClearanceState::Verifying, None);
            self.status.clone()
        }
    }

    /// 창 생성이 실패했을 때 호출한다. 상태와 revision은 바뀌지 않는다.
    pub fn open_failed(&mut self) -> ClearanceStatus {
        self.pending_open = None;
        self.status.clone()
    }

    /// PageLoad Finished 때 읽은 쿠키+UA 관찰값을 처리한다.
    ///
    /// 창이 열려 있는 동안에는 `cf_clearance`가 **새로 생기거나 값이 바뀐 경우에만**
    /// 확인한다. `cf_clearance`가 없으면 관찰값만 기록하고 확인하지 않는다. 다른
    /// 쿠키나 User-Agent 변화만으로는 확인하지 않는다. 후보 세션이 마지막으로 통과한
    /// 세션과 같아도 확인하지 않는다.
    ///
    /// 이미 확인이 진행 중이면 최신 후보를 대기열에 두고, 진행 중이던 확인의 결과는
    /// 무효가 된다. 이전 대기 후보는 최신 후보로 대체된다.
    pub fn page_load_observed(&mut self, observation: ObservedSession) -> PageLoadOutcome {
        if !self.window_open || self.phase != ClosePhase::Open {
            return PageLoadOutcome::Ignored;
        }
        let ObservedSession {
            session,
            cf_clearance,
        } = observation;

        // cf_clearance가 없으면 기록만 하고 확인하지 않는다.
        let Some(cf_value) = cf_clearance else {
            self.last_seen_cf_clearance = None;
            return PageLoadOutcome::NoCheck;
        };
        // 같은 값이면 확인하지 않는다(다른 쿠키/UA 변화 포함).
        if self.last_seen_cf_clearance.as_deref() == Some(cf_value.as_str()) {
            return PageLoadOutcome::NoCheck;
        }
        // 새로 생겼거나 바뀐 값이다. 확인을 시작하든 아니든 관찰값으로 기록한다.
        self.last_seen_cf_clearance = Some(cf_value);

        // 이미 통과한 세션과 같으면 다시 확인할 필요가 없다(특히 수동 창).
        if self.last_verified.as_ref() == Some(&session) {
            return PageLoadOutcome::NoCheck;
        }

        if self.active_check.is_some() {
            // 진행 중인 확인은 이 최신 후보에게 밀려 무효가 된다. 이전 대기 후보는
            // 버리고 최신 후보만 남긴다.
            self.queued_check = Some(QueuedCheck { session });
            return PageLoadOutcome::Queued {
                status: self.status.clone(),
            };
        }

        let check_id = self.allocate_check_id();
        let verify_url = self.current_verify_url();
        self.active_check = Some(ActiveCheck {
            id: check_id,
            session: session.clone(),
            cf_clearance_present: true,
            kind: CheckKind::PageLoad,
        });
        self.queued_check = None;
        self.set_status(ClearanceState::Checking, None);
        PageLoadOutcome::StartCheck {
            check_id,
            session,
            verify_url,
            status: self.status.clone(),
        }
    }

    /// 진행 중이던 확인(페이지 로드 또는 최종 확인)이 끝났을 때 호출한다.
    ///
    /// 최신 확인의 결과만 상태에 반영한다. 오래된 `check_id`는 무시한다. 대기 중인
    /// 최신 후보가 있으면 진행 중이던 확인의 결과는 무시하고 그 후보로 다음 확인을
    /// 시작한다([`CheckOutcome::next_check`]). 최종 확인 결과는 [`CheckOutcome::close_window`]로
    /// 창을 닫게 하며, 실패해도 창은 닫힌다.
    pub fn check_finished(
        &mut self,
        check_id: u64,
        result: Result<(), TransportError>,
    ) -> CheckOutcome {
        let matches_active = self
            .active_check
            .as_ref()
            .is_some_and(|active| active.id == check_id);
        if !matches_active {
            return self.check_outcome(false, false, None);
        }

        // 대기 중인 최신 후보가 있으면 진행 중이던 확인은 이미 무효다. 그 결과를
        // 버리고 최신 후보로 다음 확인을 시작한다.
        if let Some(queued) = self.queued_check.take() {
            self.active_check = None;
            if self.window_open && self.phase == ClosePhase::Open {
                let next_id = self.allocate_check_id();
                let verify_url = self.current_verify_url();
                let session = queued.session;
                self.active_check = Some(ActiveCheck {
                    id: next_id,
                    session: session.clone(),
                    cf_clearance_present: true,
                    kind: CheckKind::PageLoad,
                });
                self.set_status(ClearanceState::Checking, None);
                return CheckOutcome {
                    status: self.status.clone(),
                    close_window: false,
                    auto_close: false,
                    next_check: Some(NextCheck {
                        check_id: next_id,
                        session,
                        verify_url,
                    }),
                };
            }
            return self.check_outcome(false, false, None);
        }

        let active = self
            .active_check
            .take()
            .expect("active check was matched above");
        match active.kind {
            CheckKind::Final => self.finish_final_check(active, result),
            CheckKind::PageLoad => self.finish_page_load_check(active, result),
        }
    }

    /// CloseRequested 때 호출한다.
    ///
    /// - 자동 닫힘 통과 직후이거나 창이 이미 없으면 [`CloseRequestOutcome::AllowClose`].
    /// - 닫기 처리가 이미 진행 중이면 [`CloseRequestOutcome::Wait`] — `prevent_close` 유지.
    /// - 그 밖에는 닫기 처리를 시작하고 [`CloseRequestOutcome::ReadFinalSession`]을
    ///   돌려준다. 이때 진행 중·대기 중인 페이지 로드 확인은 무효화된다. 상태와
    ///   revision은 아직 바뀌지 않는다.
    pub fn close_requested(&mut self) -> CloseRequestOutcome {
        if !self.window_open {
            return CloseRequestOutcome::AllowClose;
        }
        match self.phase {
            ClosePhase::CloseNow => CloseRequestOutcome::AllowClose,
            ClosePhase::AwaitingFinalObservation | ClosePhase::FinalCheckPending => {
                CloseRequestOutcome::Wait
            }
            ClosePhase::Open => {
                self.phase = ClosePhase::AwaitingFinalObservation;
                // 최종 확인이 항상 이긴다. 진행 중/대기 중 페이지 로드 확인은 무효화한다.
                self.active_check = None;
                self.queued_check = None;
                CloseRequestOutcome::ReadFinalSession
            }
        }
    }

    /// CloseRequested 뒤 셸이 읽은 최종 쿠키+UA 관찰값으로 닫기를 진행한다.
    ///
    /// - 쿠키가 전혀 없으면(관찰값 `None` 또는 쿠키 없는 세션) 확인 없이 창을 닫고,
    ///   **창을 열기 전 상태(state+error와 pending URL)**로 복원한다.
    /// - 후보 세션(쿠키+UA)이 마지막으로 통과한 세션과 같으면 네트워크 확인 없이
    ///   `ready`가 되고 창을 닫는다.
    /// - 다르거나 통과한 세션이 없으면 최종 확인을 한 번 시작한다. 진행 중·대기 중
    ///   확인은 무효화되고 최종 확인 결과가 이긴다.
    pub fn finalize_close(&mut self, observation: Option<ObservedSession>) -> CloseOutcome {
        if !self.window_open {
            return CloseOutcome::CloseNow {
                status: self.status.clone(),
            };
        }
        match self.phase {
            ClosePhase::CloseNow => {
                return CloseOutcome::CloseNow {
                    status: self.status.clone(),
                };
            }
            ClosePhase::FinalCheckPending => {
                return CloseOutcome::Wait {
                    status: self.status.clone(),
                };
            }
            ClosePhase::Open => {
                // close_requested 없이 바로 들어온 경우도 닫기 시작으로 받아들인다.
                self.phase = ClosePhase::AwaitingFinalObservation;
            }
            ClosePhase::AwaitingFinalObservation => {}
        }

        // 최종 확인은 언제나 진행 중·대기 중 확인을 무효화한다.
        self.active_check = None;
        self.queued_check = None;

        let observation = observation.filter(|observed| observed.session.has_cookies());
        let Some(ObservedSession {
            session,
            cf_clearance,
        }) = observation
        else {
            // 확인할 쿠키가 없으면 창 열기 전 상태로 복원하고 닫는다.
            self.restore_before_open();
            self.phase = ClosePhase::CloseNow;
            return CloseOutcome::CloseNow {
                status: self.status.clone(),
            };
        };

        if self.last_verified.as_ref() == Some(&session) {
            // 이미 통과한 세션과 같으면 네트워크 확인 없이 ready.
            self.pending_challenge_url = None;
            self.set_status(ClearanceState::Ready, None);
            self.phase = ClosePhase::CloseNow;
            return CloseOutcome::CloseNow {
                status: self.status.clone(),
            };
        }

        let check_id = self.allocate_check_id();
        let verify_url = self.current_verify_url();
        self.active_check = Some(ActiveCheck {
            id: check_id,
            session: session.clone(),
            cf_clearance_present: cf_clearance.is_some(),
            kind: CheckKind::Final,
        });
        self.phase = ClosePhase::FinalCheckPending;
        self.set_status(ClearanceState::Checking, None);
        CloseOutcome::StartCheck {
            check_id,
            session,
            verify_url,
            status: self.status.clone(),
        }
    }

    /// 정상적으로 창이 닫혔을 때 호출한다.
    ///
    /// 최종 확인 결과를 기다리는 중에 창이 먼저 닫힌 경우에는 `checking`과 진행 중인
    /// 최종 확인을 유지해 나중에 결과를 그대로 적용한다. 그 밖에는 열림·닫기 관련
    /// 상태를 정리하고, `verifying`·`checking`이었다면 pending 챌린지가 있을 때
    /// `required`, 없으면 `idle`로 돌린다. `ready`와 `failed`는 그대로 유지한다.
    pub fn window_closed(&mut self) -> ClearanceStatus {
        if self.phase == ClosePhase::FinalCheckPending && self.active_check.is_some() {
            self.window_open = false;
            self.auto_close = false;
            self.verification_url = None;
            self.last_seen_cf_clearance = None;
            self.before_open = None;
            self.pending_open = None;
            return self.status.clone();
        }
        self.finish_window_close()
    }

    /// 창이 예상 밖으로 파괴되었을 때(OS/프로세스 종료 등) 호출한다.
    ///
    /// 진행 중·대기 중 확인을 무효화한다(늦은 결과는 무시됨). `verifying`·`checking`은
    /// pending 챌린지가 있으면 `required`, 없으면 `idle`로 돌리고, `ready`·`failed`는
    /// 유지한다.
    pub fn window_destroyed(&mut self) -> ClearanceStatus {
        self.finish_window_close()
    }

    // ---------------------------------------------------------------------
    // 내부 구현
    // ---------------------------------------------------------------------

    /// 상태가 실제로 바뀔 때만 revision을 +1 한다.
    ///
    /// `failed`가 아니면 `error`는 항상 지운다. `error`는 `failed`일 때만 존재한다.
    fn set_status(&mut self, state: ClearanceState, error: Option<EngineError>) -> bool {
        let error = if state == ClearanceState::Failed {
            debug_assert!(error.is_some(), "failed 상태에는 EngineError가 필요하다");
            error
        } else {
            None
        };
        if self.status.state == state && self.status.error == error {
            return false;
        }
        self.status.revision += 1;
        self.status.state = state;
        self.status.error = error;
        true
    }

    fn allocate_check_id(&mut self) -> u64 {
        self.next_check_id += 1;
        self.next_check_id
    }

    fn current_verify_url(&self) -> Url {
        self.verification_url
            .clone()
            .or_else(|| self.pending_challenge_url.clone())
            .unwrap_or_else(|| self.site_home.clone())
    }

    /// pending 챌린지 URL이 비어 있을 때만 확인 오류의 URL을 기록한다.
    /// (수동으로 연 창이 인증 중 챌린지를 받은 뒤 닫혔을 때 다음 열기 대상이 된다.)
    fn record_pending_challenge_if_none(&mut self, challenged_url: Url) {
        if self.pending_challenge_url.is_none() {
            self.pending_challenge_url = Some(challenged_url);
        }
    }

    fn check_outcome(
        &self,
        close_window: bool,
        auto_close: bool,
        next_check: Option<NextCheck>,
    ) -> CheckOutcome {
        CheckOutcome {
            status: self.status.clone(),
            close_window,
            auto_close,
            next_check,
        }
    }

    fn finish_page_load_check(
        &mut self,
        active: ActiveCheck,
        result: Result<(), TransportError>,
    ) -> CheckOutcome {
        match result {
            Ok(()) => {
                self.last_verified = Some(active.session);
                self.pending_challenge_url = None;
                if self.auto_close && self.window_open {
                    // 챌린지 때문에 연 창: 통과하면 ready로 두고 창을 닫게 한다.
                    // 이어지는 CloseRequested는 추가 확인 없이 AllowClose다.
                    self.set_status(ClearanceState::Ready, None);
                    self.phase = ClosePhase::CloseNow;
                    self.check_outcome(true, true, None)
                } else if !self.window_open {
                    self.set_status(ClearanceState::Ready, None);
                    self.check_outcome(false, false, None)
                } else {
                    // 직접 연 창: 세션만 저장하고 창은 열린 채 verifying으로 둔다.
                    self.set_status(ClearanceState::Verifying, None);
                    self.check_outcome(false, false, None)
                }
            }
            Err(TransportError::ChallengeRequired(url)) => {
                // 창이 열려 있는 동안의 확인이 또 챌린지를 받으면 failed가 아니라
                // verifying으로 돌아가 사용자가 계속할 수 있게 한다. last_verified는
                // 건드리지 않는다. auto_close 플래그도 바꾸지 않는다(수동 창은 계속
                // 사용자가 닫는다).
                self.record_pending_challenge_if_none(url);
                self.set_status(ClearanceState::Verifying, None);
                self.check_outcome(false, false, None)
            }
            Err(error) => {
                self.set_status(ClearanceState::Failed, Some(clearance_error(error)));
                self.check_outcome(false, false, None)
            }
        }
    }

    fn finish_final_check(
        &mut self,
        active: ActiveCheck,
        result: Result<(), TransportError>,
    ) -> CheckOutcome {
        // 최종 확인은 통과하든 실패하든 창을 닫는다. 이어지는 CloseRequested는
        // 추가 확인 없이 AllowClose다.
        self.phase = ClosePhase::CloseNow;
        match result {
            Ok(()) => {
                self.last_verified = Some(active.session);
                self.pending_challenge_url = None;
                self.set_status(ClearanceState::Ready, None);
            }
            Err(TransportError::ChallengeRequired(url)) => {
                let error = clearance_error(TransportError::ChallengeRequired(url.clone()));
                self.record_pending_challenge_if_none(url);
                if active.cf_clearance_present {
                    // 챌린지를 받았고 후보 쿠키에 cf_clearance가 있었다.
                    self.set_status(ClearanceState::Failed, Some(error));
                } else {
                    // 챌린지를 받았지만 후보에 cf_clearance가 없었다.
                    self.set_status(ClearanceState::Required, None);
                }
            }
            Err(error) => {
                self.set_status(ClearanceState::Failed, Some(clearance_error(error)));
            }
        }
        self.check_outcome(true, false, None)
    }

    /// 쿠키 없이 닫을 때 창 열기 전 상태로 복원한다.
    fn restore_before_open(&mut self) {
        let Some(before) = self.before_open.take() else {
            let state = if self.pending_challenge_url.is_some() {
                ClearanceState::Required
            } else {
                ClearanceState::Idle
            };
            self.set_status(state, None);
            return;
        };
        self.pending_challenge_url = before.pending_challenge_url;
        if matches!(
            before.state,
            ClearanceState::Verifying | ClearanceState::Checking
        ) {
            let state = if self.pending_challenge_url.is_some() {
                ClearanceState::Required
            } else {
                ClearanceState::Idle
            };
            self.set_status(state, None);
            return;
        }
        let error = if before.state == ClearanceState::Failed {
            before.error
        } else {
            None
        };
        self.set_status(before.state, error);
    }

    /// 창이 사라진 뒤의 공통 정리. verifying/checking이면 required 또는 idle로 돌린다.
    fn finish_window_close(&mut self) -> ClearanceStatus {
        self.window_open = false;
        self.auto_close = false;
        self.verification_url = None;
        self.last_seen_cf_clearance = None;
        self.before_open = None;
        self.pending_open = None;
        self.active_check = None;
        self.queued_check = None;
        self.phase = ClosePhase::Open;
        if matches!(
            self.status.state,
            ClearanceState::Verifying | ClearanceState::Checking
        ) {
            let state = if self.pending_challenge_url.is_some() {
                ClearanceState::Required
            } else {
                ClearanceState::Idle
            };
            self.set_status(state, None);
        }
        self.status.clone()
    }
}

/// 인증 확인 실패를 화면용 [`EngineError`]로 바꾼다.
///
/// `TransportError`의 코드를 보존하고 HTTP에서 온 오류에는 `status`를, 요청 제한에는
/// `retry_after_seconds`를 채운다. 메시지는 고정된 영문이며 쿠키 이름·값·세션 정보는
/// 절대 포함하지 않는다.
pub fn clearance_error(error: TransportError) -> EngineError {
    match error {
        TransportError::ChallengeRequired(_) => EngineError::new(
            ErrorCode::ChallengeRequired,
            "The site still requires a Clearance Session after verification (challenge response).",
        ),
        TransportError::AccessDenied => {
            let mut engine = EngineError::new(
                ErrorCode::AccessDenied,
                "The site denied access while verifying the Clearance Session (HTTP 403).",
            );
            engine.status = Some(403);
            engine
        }
        TransportError::ConnectionResetExhausted => EngineError::new(
            ErrorCode::ConnectionResetExhausted,
            "The connection was reset repeatedly while verifying the Clearance Session.",
        ),
        TransportError::RateLimited { retry_after } => {
            let message = match retry_after {
                Some(delay) => format!(
                    "The site rate-limited the verification request (HTTP 429; retry after {}s).",
                    delay.as_secs()
                ),
                None => "The site rate-limited the verification request (HTTP 429).".to_string(),
            };
            let mut engine = EngineError::new(ErrorCode::RateLimited, message);
            engine.status = Some(429);
            if let Some(delay) = retry_after {
                engine.retry_after_seconds = Some(delay.as_secs());
            }
            engine
        }
        TransportError::NotFound => {
            let mut engine = EngineError::new(
                ErrorCode::NotFound,
                "The verification URL was not found (HTTP 404).",
            );
            engine.status = Some(404);
            engine
        }
        TransportError::UnexpectedContent(_) => EngineError::new(
            ErrorCode::UnexpectedContent,
            "The verification response had unexpected content.",
        ),
        TransportError::HttpError { status } => {
            let mut engine = EngineError::new(
                ErrorCode::HttpError,
                format!("The site returned HTTP {status} while verifying the Clearance Session."),
            );
            engine.status = Some(status);
            engine
        }
        TransportError::RequestFailed(_) => EngineError::new(
            ErrorCode::NetworkError,
            "The verification request failed because of a network error or timeout.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("valid test URL")
    }

    fn home() -> Url {
        url("https://hentaipaw.com/")
    }

    fn challenged() -> Url {
        url("https://hentaipaw.com/articles/123")
    }

    fn machine() -> ClearanceMachine {
        ClearanceMachine::new(home())
    }

    fn observed_from(pairs: &[(&str, &str)], user_agent: &str) -> ObservedSession {
        let cookies: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        ObservedSession::from_cookies(&cookies, user_agent).expect("test cookie jar is non-empty")
    }

    fn with_cf(cf_clearance: Option<&str>, user_agent: &str) -> ObservedSession {
        match cf_clearance {
            Some(value) => observed_from(
                &[("__cf_bm", "pre-auth-value"), ("cf_clearance", value)],
                user_agent,
            ),
            None => observed_from(&[("__cf_bm", "pre-auth-value")], user_agent),
        }
    }

    fn open_plan(m: &mut ClearanceMachine) -> (Url, bool) {
        match m.begin_open() {
            OpenRequest::Create { url, auto_close } => (url, auto_close),
            OpenRequest::FocusExisting => panic!("expected a new window to be created"),
        }
    }

    fn open_window(m: &mut ClearanceMachine) -> (Url, bool) {
        let (url, auto_close) = open_plan(m);
        m.window_opened();
        (url, auto_close)
    }

    fn start_page_check(outcome: PageLoadOutcome) -> (u64, ClearanceSession, Url, ClearanceStatus) {
        match outcome {
            PageLoadOutcome::StartCheck {
                check_id,
                session,
                verify_url,
                status,
            } => (check_id, session, verify_url, status),
            other => panic!("expected StartCheck, got {other:?}"),
        }
    }

    fn start_close_check(outcome: CloseOutcome) -> (u64, ClearanceSession, Url, ClearanceStatus) {
        match outcome {
            CloseOutcome::StartCheck {
                check_id,
                session,
                verify_url,
                status,
            } => (check_id, session, verify_url, status),
            other => panic!("expected final StartCheck, got {other:?}"),
        }
    }

    fn expect_close_now(outcome: CloseOutcome) -> ClearanceStatus {
        match outcome {
            CloseOutcome::CloseNow { status } => status,
            other => panic!("expected CloseNow, got {other:?}"),
        }
    }

    fn assert_same_status(previous: &ClearanceStatus, next: &ClearanceStatus) {
        assert_eq!(
            previous.revision, next.revision,
            "revision must not change without a status change: {previous:?} -> {next:?}"
        );
        assert_eq!(previous.state, next.state);
        assert_eq!(previous.error, next.error);
    }

    fn assert_status_changed(previous: &ClearanceStatus, next: &ClearanceStatus) {
        assert!(
            next.revision > previous.revision,
            "revision must increase: {previous:?} -> {next:?}"
        );
    }

    fn assert_failed(status: &ClearanceStatus, code: ErrorCode) -> EngineError {
        assert_eq!(status.state, ClearanceState::Failed);
        let error = status
            .error
            .clone()
            .expect("failed status carries an error");
        assert_eq!(error.code, code);
        assert!(!error.message.is_empty());
        assert!(!error.message.contains("cf_clearance"));
        assert!(!error.message.contains("__cf_bm"));
        error
    }

    /// 챌린지로 연 창이 페이지 로드 확인을 통과해 자동으로 닫히는 흐름.
    fn pass_auto_close_window(m: &mut ClearanceMachine) {
        m.challenge_received(challenged());
        assert_eq!(open_plan(m), (challenged(), true));
        let status = m.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_page_check(m.page_load_observed(observation));
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert!(outcome.close_window);
        assert!(outcome.auto_close);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    /// 직접 연 창이 페이지 로드 확인에서 챌린지가 아닌 오류로 실패하고, 창이 예상 밖으로
    /// 파괴된 뒤의 `failed` 상태.
    fn fail_manual_window(m: &mut ClearanceMachine) -> EngineError {
        let (target, auto_close) = open_window(m);
        assert_eq!(target, home());
        assert!(!auto_close);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_page_check(m.page_load_observed(observation));
        let outcome = m.check_finished(check_id, Err(TransportError::AccessDenied));
        let error = assert_failed(&outcome.status, ErrorCode::AccessDenied);
        m.window_destroyed();
        assert_eq!(m.status().state, ClearanceState::Failed);
        error
    }

    // -----------------------------------------------------------------
    // 직렬화 / revision
    // -----------------------------------------------------------------

    #[test]
    fn initial_status_is_idle_at_revision_zero_and_json_matches_the_contract() {
        let m = machine();
        let status = m.status();
        assert_eq!(status.revision, 0);
        assert_eq!(status.state, ClearanceState::Idle);
        assert_eq!(status.error, None);
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            serde_json::json!({"revision": 0, "state": "idle"})
        );
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"revision":0,"state":"idle"}"#
        );
    }

    #[test]
    fn all_six_states_serialize_lowercase_and_error_is_present_only_when_failed() {
        let idle = machine().status();
        assert_eq!(
            serde_json::to_value(&idle).unwrap(),
            serde_json::json!({"revision": 0, "state": "idle"})
        );

        let mut required_machine = machine();
        let required = required_machine.challenge_received(challenged());
        assert_eq!(
            serde_json::to_value(&required).unwrap(),
            serde_json::json!({"revision": 1, "state": "required"})
        );

        let mut verifying_machine = machine();
        open_window(&mut verifying_machine);
        let verifying = verifying_machine.status();
        assert_eq!(
            serde_json::to_value(&verifying).unwrap(),
            serde_json::json!({"revision": 1, "state": "verifying"})
        );

        let mut checking_machine = machine();
        open_window(&mut checking_machine);
        let (_, _, _, checking) =
            start_page_check(checking_machine.page_load_observed(with_cf(Some("v1"), "UA")));
        assert_eq!(
            serde_json::to_value(&checking).unwrap(),
            serde_json::json!({"revision": 2, "state": "checking"})
        );

        let mut ready_machine = machine();
        ready_machine.challenge_received(challenged());
        open_window(&mut ready_machine);
        let (check_id, ..) =
            start_page_check(ready_machine.page_load_observed(with_cf(Some("v1"), "UA")));
        let ready = ready_machine.check_finished(check_id, Ok(())).status;
        assert_eq!(
            serde_json::to_value(&ready).unwrap(),
            serde_json::json!({"revision": 4, "state": "ready"})
        );

        let mut failed_machine = machine();
        open_window(&mut failed_machine);
        let (check_id, ..) =
            start_page_check(failed_machine.page_load_observed(with_cf(Some("v1"), "UA")));
        let failed = failed_machine
            .check_finished(check_id, Err(TransportError::AccessDenied))
            .status;
        let failed_json = serde_json::to_value(&failed).unwrap();
        assert_eq!(failed_json["revision"], 3);
        assert_eq!(failed_json["state"], "failed");
        let failed_object = failed_json.as_object().unwrap();
        assert_eq!(failed_object.len(), 3);
        assert_eq!(failed_object["error"]["code"], "access_denied");
        assert_eq!(failed_object["error"]["status"], 403);
        assert!(failed_object["error"]["message"].is_string());
        assert!(!failed_object.contains_key("path"));
        assert!(!failed_object.contains_key("slideIndex"));

        for status in [&idle, &required, &verifying, &checking, &ready] {
            let value = serde_json::to_value(status).unwrap();
            let object = value.as_object().unwrap();
            assert_eq!(object.len(), 2, "unexpected keys for {status:?}");
            assert!(
                !object.contains_key("error"),
                "error must be omitted unless failed: {status:?}"
            );
        }
    }

    #[test]
    fn revision_is_strictly_monotonic_and_never_bumps_for_the_same_status() {
        let mut m = machine();
        let mut previous = m.status();
        assert_eq!(previous.revision, 0);

        let next = m.challenge_received(challenged());
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 1);
        previous = next;

        let next = m.challenge_received(challenged());
        assert_same_status(&previous, &next);
        previous = next;

        let refreshed = url("https://hentaipaw.com/articles/999");
        let next = m.challenge_received(refreshed.clone());
        assert_same_status(&previous, &next);
        assert_eq!(m.pending_challenge_url(), Some(&refreshed));
        previous = next;

        assert!(matches!(m.begin_open(), OpenRequest::Create { .. }));
        assert_same_status(&previous, &m.status());
        previous = m.status();

        let next = m.window_opened();
        assert_status_changed(&previous, &next);
        assert_eq!(next.state, ClearanceState::Verifying);
        assert_eq!(next.revision, 2);
        previous = next;

        let next = m.challenge_received(challenged());
        assert_same_status(&previous, &next);
        previous = next;

        assert!(matches!(
            m.page_load_observed(with_cf(None, "WebView2 UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&previous, &m.status());

        let (first_check, _, _, next) =
            start_page_check(m.page_load_observed(with_cf(Some("v1"), "WebView2 UA")));
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 3);
        previous = next;

        let next = m.check_finished(first_check, Ok(())).status;
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 4);
        assert_eq!(next.state, ClearanceState::Ready);
        previous = next;

        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        assert_same_status(&previous, &m.status());
        let next = m.window_closed();
        assert_same_status(&previous, &next);
        previous = next;

        assert!(matches!(m.begin_open(), OpenRequest::Create { .. }));
        assert_same_status(&previous, &m.status());
        let next = m.window_opened();
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 5);
        previous = next;

        // 같은 cf_clearance 값이고 이미 통과한 세션이므로 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v1"), "WebView2 UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&previous, &m.status());

        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        assert_same_status(&previous, &m.status());
        let next = expect_close_now(m.finalize_close(Some(with_cf(Some("v1"), "WebView2 UA"))));
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 6);
        assert_eq!(next.state, ClearanceState::Ready);
        previous = next;

        let next = m.window_closed();
        assert_same_status(&previous, &next);
        previous = next;

        let next = m.challenge_received(challenged());
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 7);
        assert_eq!(next.state, ClearanceState::Required);
        previous = next;

        assert!(matches!(m.begin_open(), OpenRequest::Create { .. }));
        let next = m.window_opened();
        assert_status_changed(&previous, &next);
        assert_eq!(next.revision, 8);
        previous = next;

        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let next = expect_close_now(m.finalize_close(None));
        assert_status_changed(&previous, &next);
        assert_eq!(next.state, ClearanceState::Required);
        assert_eq!(next.revision, 9);
        previous = next;

        let next = m.window_closed();
        assert_same_status(&previous, &next);
        assert_eq!(next.revision, 9);
    }

    // -----------------------------------------------------------------
    // 챌린지
    // -----------------------------------------------------------------

    #[test]
    fn challenge_moves_idle_ready_and_failed_to_required_and_clears_error() {
        let mut idle = machine();
        let next = idle.challenge_received(challenged());
        assert_eq!(next.state, ClearanceState::Required);
        assert_eq!(next.error, None);
        assert_eq!(next.revision, 1);
        assert_eq!(idle.pending_challenge_url(), Some(&challenged()));

        let mut ready = machine();
        pass_auto_close_window(&mut ready);
        let before = ready.status();
        let next = ready.challenge_received(challenged());
        assert_status_changed(&before, &next);
        assert_eq!(next.state, ClearanceState::Required);
        assert_eq!(next.error, None);
        assert_eq!(ready.pending_challenge_url(), Some(&challenged()));

        let mut failed = machine();
        let old_error = fail_manual_window(&mut failed);
        let before = failed.status();
        assert_eq!(before.state, ClearanceState::Failed);
        assert_eq!(before.error.as_ref(), Some(&old_error));
        let next = failed.challenge_received(challenged());
        assert_status_changed(&before, &next);
        assert_eq!(next.state, ClearanceState::Required);
        assert_eq!(next.error, None);
        assert_eq!(failed.pending_challenge_url(), Some(&challenged()));
    }

    #[test]
    fn required_same_state_refreshes_pending_url_without_revision_bump_or_event() {
        let mut m = machine();
        let first = m.challenge_received(challenged());
        let refreshed = url("https://hentaipaw.com/articles/999");
        let second = m.challenge_received(refreshed.clone());
        assert_eq!(first, second);
        assert_eq!(second.revision, 1);
        assert_eq!(m.pending_challenge_url(), Some(&refreshed));
        let (target, auto_close) = open_plan(&mut m);
        assert_eq!(target, refreshed);
        assert!(auto_close);
        assert_eq!(m.status().revision, 1);
    }

    #[test]
    fn challenge_is_ignored_while_window_is_open_verifying_or_checking() {
        let ignored_url = url("https://hentaipaw.com/articles/999");

        // 직접 연 창: verifying, pending 없음
        let mut manual = machine();
        open_window(&mut manual);
        let before = manual.status();
        let next = manual.challenge_received(ignored_url.clone());
        assert_same_status(&before, &next);
        assert_eq!(next.state, ClearanceState::Verifying);
        assert_eq!(manual.pending_challenge_url(), None);
        assert_eq!(manual.begin_open(), OpenRequest::FocusExisting);

        // 같은 창이 checking일 때
        let (check_id, ..) = start_page_check(manual.page_load_observed(with_cf(Some("v1"), "UA")));
        let before = manual.status();
        assert_eq!(before.state, ClearanceState::Checking);
        let next = manual.challenge_received(ignored_url.clone());
        assert_same_status(&before, &next);
        assert_eq!(next.state, ClearanceState::Checking);
        assert_eq!(manual.pending_challenge_url(), None);
        let _ = check_id;

        // 챌린지로 연 창: 기존 pending은 그대로 유지된다.
        let mut challenged_window = machine();
        challenged_window.challenge_received(challenged());
        open_window(&mut challenged_window);
        let before = challenged_window.status();
        let next = challenged_window.challenge_received(ignored_url.clone());
        assert_same_status(&before, &next);
        assert_eq!(
            challenged_window.pending_challenge_url(),
            Some(&challenged())
        );

        // 자동 닫힘 직후 ready이지만 창이 아직 닫히기 전인 순간에도 무시한다.
        let mut auto = machine();
        auto.challenge_received(challenged());
        open_window(&mut auto);
        let (check_id, ..) = start_page_check(auto.page_load_observed(with_cf(Some("v1"), "UA")));
        let outcome = auto.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        let before = auto.status();
        let next = auto.challenge_received(ignored_url);
        assert_same_status(&before, &next);
        assert_eq!(auto.pending_challenge_url(), None);
    }

    // -----------------------------------------------------------------
    // 창 열기
    // -----------------------------------------------------------------

    #[test]
    fn open_targets_pending_challenge_url_else_site_home_and_sets_auto_close() {
        // 챌린지 없음 → 사이트 첫 화면, auto_close=false
        let mut manual = machine();
        let (target, auto_close) = open_plan(&mut manual);
        assert_eq!(target, home());
        assert!(!auto_close);
        assert_eq!(manual.status(), ClearanceStatus::initial());
        assert!(!manual.window_is_open());
        assert_eq!(manual.verification_url(), None);

        let status = manual.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 1);
        assert!(manual.window_is_open());
        assert!(!manual.auto_close());
        assert_eq!(manual.verification_url(), Some(&home()));

        // 챌린지 있음 → 챌린지 URL, auto_close=true
        let mut challenged_machine = machine();
        challenged_machine.challenge_received(challenged());
        let before = challenged_machine.status();
        let (target, auto_close) = open_plan(&mut challenged_machine);
        assert_eq!(target, challenged());
        assert!(auto_close);
        assert_eq!(challenged_machine.status(), before);
        let status = challenged_machine.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.revision, before.revision + 1);
        assert!(challenged_machine.auto_close());
        assert_eq!(challenged_machine.verification_url(), Some(&challenged()));
        assert_eq!(
            challenged_machine.pending_challenge_url(),
            Some(&challenged())
        );
    }

    #[test]
    fn opening_is_allowed_from_ready_and_failed_states() {
        let mut ready = machine();
        pass_auto_close_window(&mut ready);
        let before = ready.status();
        let (target, auto_close) = open_plan(&mut ready);
        assert_eq!(target, home());
        assert!(!auto_close);
        let status = ready.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_status_changed(&before, &status);
        assert!(!ready.auto_close());

        let mut failed = machine();
        let old_error = fail_manual_window(&mut failed);
        let before = failed.status();
        assert_eq!(before.error.as_ref(), Some(&old_error));
        let (target, auto_close) = open_plan(&mut failed);
        assert_eq!(target, home());
        assert!(!auto_close);
        let status = failed.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_status_changed(&before, &status);
    }

    #[test]
    fn window_creation_failure_leaves_status_and_revision_unchanged() {
        // idle: revision 0 그대로
        let mut idle = machine();
        let before = idle.status();
        assert!(matches!(idle.begin_open(), OpenRequest::Create { .. }));
        let after = idle.open_failed();
        assert_eq!(after, before);
        assert_eq!(after.revision, 0);
        assert_eq!(after.state, ClearanceState::Idle);
        assert!(!idle.window_is_open());
        assert_eq!(idle.verification_url(), None);
        assert_eq!(idle.pending_challenge_url(), None);
        assert!(matches!(idle.begin_open(), OpenRequest::Create { .. }));
        idle.open_failed();

        // required: revision 1 그대로
        let mut required = machine();
        required.challenge_received(challenged());
        let before = required.status();
        assert!(matches!(required.begin_open(), OpenRequest::Create { .. }));
        let after = required.open_failed();
        assert_eq!(after, before);
        assert_eq!(after.revision, 1);
        assert_eq!(after.state, ClearanceState::Required);
        assert_eq!(required.pending_challenge_url(), Some(&challenged()));
        assert!(!required.window_is_open());
        assert_eq!(required.verification_url(), None);
        // 실패 뒤 다시 계획해도 같은 챌린지 URL과 auto_close
        assert_eq!(open_plan(&mut required), (challenged(), true));
        required.open_failed();

        // failed: 오류 상태도 그대로
        let mut failed = machine();
        let old_error = fail_manual_window(&mut failed);
        let before = failed.status();
        assert!(matches!(failed.begin_open(), OpenRequest::Create { .. }));
        let after = failed.open_failed();
        assert_eq!(after, before);
        assert_eq!(after.state, ClearanceState::Failed);
        assert_eq!(after.error, Some(old_error));
    }

    #[test]
    fn begin_open_focuses_an_existing_window_without_any_state_change() {
        let mut m = machine();
        open_window(&mut m);
        let before = m.status();
        assert_eq!(m.begin_open(), OpenRequest::FocusExisting);
        assert_same_status(&before, &m.status());
        assert!(m.window_is_open());

        let (check_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        let before = m.status();
        assert_eq!(before.state, ClearanceState::Checking);
        assert_eq!(m.begin_open(), OpenRequest::FocusExisting);
        assert_same_status(&before, &m.status());
        assert!(m.window_is_open());
        let _ = check_id;
    }

    #[test]
    fn each_window_open_resets_the_last_seen_cf_clearance() {
        let mut m = machine();
        open_window(&mut m);
        let (check_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        let outcome = m.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_eq!(outcome.status.state, ClearanceState::Failed);
        m.window_destroyed();
        assert_eq!(m.status().state, ClearanceState::Failed);

        // 다시 열면 마지막 관찰값이 초기화되어, 같은 cf_clearance 값이라도 새 확인을
        // 시작한다(통과한 세션이 없으므로 last_verified dedupe도 해당 없음).
        open_window(&mut m);
        let (next_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        assert!(next_id > check_id);
        assert_eq!(m.status().state, ClearanceState::Checking);
    }

    // -----------------------------------------------------------------
    // 페이지 로드 관찰 / 페이지 로드 확인
    // -----------------------------------------------------------------

    #[test]
    fn pre_auth_cookies_alone_never_trigger_a_check_or_failed() {
        let mut m = machine();
        open_window(&mut m);
        let before = m.status();

        assert!(matches!(
            m.page_load_observed(observed_from(&[("__cf_bm", "pre-auth-a")], "UA-1")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&before, &m.status());

        // 다른 쿠키(__cf_bm 등) 변화만으로는 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(observed_from(&[("__cf_bm", "pre-auth-b")], "UA-1")),
            PageLoadOutcome::NoCheck
        ));
        // UA 변화 + 다른 쿠키 추가도 cf_clearance가 없으면 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(observed_from(
                &[
                    ("__cf_bm", "pre-auth-b"),
                    ("__cf_chl_2", "challenge-cookie")
                ],
                "UA-2"
            )),
            PageLoadOutcome::NoCheck
        ));

        let after = m.status();
        assert_same_status(&before, &after);
        assert_eq!(after.state, ClearanceState::Verifying);
        assert_eq!(after.error, None);
        assert!(m.window_is_open());
        assert_eq!(m.last_verified_session(), None);

        // 챌린지로 연 창도 인증 전 쿠키만으로는 확인/실패하지 않는다.
        let mut auto = machine();
        auto.challenge_received(challenged());
        open_window(&mut auto);
        let before = auto.status();
        assert!(matches!(
            auto.page_load_observed(observed_from(&[("__cf_bm", "pre-auth")], "UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&before, &auto.status());
        assert_eq!(auto.status().state, ClearanceState::Verifying);
        // 자동 닫힘을 위한 통과가 없었으므로 닫기 버튼은 최종 확인 단계로 간다.
        assert_eq!(
            auto.close_requested(),
            CloseRequestOutcome::ReadFinalSession
        );
    }

    #[test]
    fn cf_clearance_disappearing_is_recorded_without_a_check_or_failure() {
        let mut m = machine();
        open_window(&mut m);
        let (check_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        let before = m.status();
        assert!(matches!(
            m.page_load_observed(with_cf(None, "UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&before, &m.status());
        assert!(m.status().error.is_none());

        // 진행 중 확인은 계속된다(직접 연 창이므로 통과하면 verifying).
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Verifying);
        assert_eq!(outcome.status.error, None);

        // 사라졌다가 같은 값이 다시 나타나면 "새로 생김"이지만 이미 통과한 세션과
        // 같으므로 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v1"), "UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_eq!(m.status().state, ClearanceState::Verifying);

        // 값이 바뀌면 새로 확인한다.
        let (next_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v2"), "UA-2")));
        assert!(next_id > check_id);
        assert_eq!(m.status().state, ClearanceState::Checking);
    }

    #[test]
    fn page_load_checks_use_the_verification_url_remembered_at_open() {
        let mut challenge_window = machine();
        challenge_window.challenge_received(challenged());
        open_window(&mut challenge_window);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (_, session, verify_url, status) =
            start_page_check(challenge_window.page_load_observed(observation.clone()));
        assert_eq!(session, *observation.session());
        assert_eq!(verify_url, challenged());
        assert_eq!(status.state, ClearanceState::Checking);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 3);

        let mut manual_window = machine();
        open_window(&mut manual_window);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (_, session, verify_url, status) =
            start_page_check(manual_window.page_load_observed(observation.clone()));
        assert_eq!(session, *observation.session());
        assert_eq!(verify_url, home());
        assert_eq!(status.state, ClearanceState::Checking);
    }

    #[test]
    fn page_load_starts_a_check_only_for_new_cf_clearance_and_single_flights_the_latest() {
        let mut m = machine();
        open_window(&mut m);
        let observation_v1 = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, _, verify_url, status) =
            start_page_check(m.page_load_observed(observation_v1));
        assert_eq!(verify_url, home());
        assert_eq!(status.state, ClearanceState::Checking);
        assert_eq!(status.revision, 2);

        // 같은 cf_clearance 값이면 다른 쿠키나 UA가 달라도 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(observed_from(
                &[("__cf_bm", "changed"), ("cf_clearance", "v1")],
                "UA-2"
            )),
            PageLoadOutcome::NoCheck
        ));
        assert_eq!(m.status().revision, 2);

        // 확인 중 새 값 → 최신 후보로 대기. 상태는 checking 유지, revision bump 없음.
        let observation_v2 = with_cf(Some("v2"), "WebView2 UA");
        assert!(matches!(
            m.page_load_observed(observation_v2),
            PageLoadOutcome::Queued { .. }
        ));
        assert_eq!(m.status().state, ClearanceState::Checking);
        assert_eq!(m.status().revision, 2);

        // 같은 v2가 또 와도 다시 대기시키지 않는다.
        let observation_v2 = with_cf(Some("v2"), "WebView2 UA");
        assert!(matches!(
            m.page_load_observed(observation_v2),
            PageLoadOutcome::NoCheck
        ));
        assert_eq!(m.status().revision, 2);

        // 더 새로운 v3가 오면 이전 대기 후보(v2)를 대체한다.
        let observation_v3 = with_cf(Some("v3"), "WebView2 UA");
        assert!(matches!(
            m.page_load_observed(observation_v3.clone()),
            PageLoadOutcome::Queued { .. }
        ));

        // 무효가 된 첫 확인이 오류로 끝나도 상태를 덮지 않고, 최신 후보(v3)를 시작한다.
        let stale = m.check_finished(first_id, Err(TransportError::AccessDenied));
        assert_eq!(stale.status.state, ClearanceState::Checking);
        assert_eq!(stale.status.error, None);
        assert!(!stale.close_window);
        assert!(!stale.auto_close);
        let next = stale.next_check.expect("queued newest candidate starts");
        assert!(next.check_id > first_id);
        assert_eq!(next.session, *observation_v3.session());
        assert_eq!(next.verify_url, home());
        assert_eq!(m.status().state, ClearanceState::Checking);
        assert_eq!(m.status().revision, 2);

        // 최신 확인 통과 → 직접 연 창이므로 verifying, last_verified는 v3 세션.
        let passed = m.check_finished(next.check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Verifying);
        assert_eq!(passed.status.error, None);
        assert!(!passed.close_window);
        assert!(!passed.auto_close);
        assert!(passed.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(observation_v3.session()));
        assert_eq!(m.status().revision, 3);

        // 이미 지나간 이전 확인 결과가 또 와도 아무 것도 덮지 않는다.
        let late = m.check_finished(first_id, Err(TransportError::AccessDenied));
        assert_eq!(late.status.state, ClearanceState::Verifying);
        assert_eq!(late.status.error, None);
        assert!(!late.close_window);
        assert!(late.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(observation_v3.session()));
        assert_eq!(m.status().revision, 3);
    }

    #[test]
    fn same_cf_value_does_not_recheck_for_other_cookie_or_user_agent_changes() {
        let mut m = machine();
        open_window(&mut m);
        let first = with_cf(Some("v1"), "UA-1");
        let (first_id, ..) = start_page_check(m.page_load_observed(first.clone()));
        let passed = m.check_finished(first_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Verifying);
        assert_eq!(m.last_verified_session(), Some(first.session()));

        let before = m.status();
        // 다른 쿠키 변화만 있고 cf_clearance 값이 같다.
        assert!(matches!(
            m.page_load_observed(observed_from(
                &[("__cf_bm", "changed"), ("cf_clearance", "v1")],
                "UA-1"
            )),
            PageLoadOutcome::NoCheck
        ));
        // UA 변화만 있고 cf_clearance 값이 같다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v1"), "UA-2")),
            PageLoadOutcome::NoCheck
        ));
        assert_same_status(&before, &m.status());
        assert_eq!(before.error, None);

        // cf_clearance 값이 바뀌면 확인한다.
        let second = with_cf(Some("v2"), "UA-2");
        let (second_id, ..) = start_page_check(m.page_load_observed(second.clone()));
        assert!(second_id > first_id);
        assert_eq!(m.status().state, ClearanceState::Checking);
        // 페이지 로드 확인이 또 챌린지를 받으면 failed가 아니라 verifying.
        let outcome = m.check_finished(
            second_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(outcome.status.state, ClearanceState::Verifying);
        assert_eq!(outcome.status.error, None);
        assert!(!outcome.close_window);
        assert_eq!(m.last_verified_session(), Some(first.session()));
        // 같은 v2 값은 다시 확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v2"), "UA-2")),
            PageLoadOutcome::NoCheck
        ));
        // 값이 v3로 바뀌면 다시 확인한다.
        let (third_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v3"), "UA-2")));
        assert!(third_id > second_id);
    }

    #[test]
    fn page_load_challenge_required_returns_to_verifying_and_allows_auto_close_on_later_pass() {
        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        let first = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, ..) = start_page_check(m.page_load_observed(first.clone()));

        let outcome = m.check_finished(
            first_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(outcome.status.state, ClearanceState::Verifying);
        assert_eq!(outcome.status.error, None);
        assert!(!outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), None);
        assert!(m.auto_close());
        assert_eq!(m.pending_challenge_url(), Some(&challenged()));
        assert!(m.window_is_open());

        // 같은 cf_clearance 값으로는 재확인하지 않는다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v1"), "WebView2 UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_eq!(m.status().state, ClearanceState::Verifying);

        // 값이 바뀌면 다시 확인하고, 통과하면 챌린지로 연 창이므로 ready + 자동 닫힘.
        let second = with_cf(Some("v2"), "WebView2 UA");
        let (second_id, ..) = start_page_check(m.page_load_observed(second.clone()));
        assert!(second_id > first_id);
        let outcome = m.check_finished(second_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(second.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn manual_window_that_gets_challenged_and_then_passes_stays_manual() {
        let mut m = machine();
        let (target, auto_close) = open_window(&mut m);
        assert_eq!(target, home());
        assert!(!auto_close);

        let first = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, ..) = start_page_check(m.page_load_observed(first));
        let challenged_outcome = m.check_finished(
            first_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(challenged_outcome.status.state, ClearanceState::Verifying);
        assert_eq!(challenged_outcome.status.error, None);
        assert!(!challenged_outcome.close_window);
        // pending은 기록하지만 수동 창의 auto_close는 바꾸지 않는다.
        assert_eq!(m.pending_challenge_url(), Some(&challenged()));
        assert!(!m.auto_close());
        assert!(m.window_is_open());
        assert_eq!(m.last_verified_session(), None);

        let second = with_cf(Some("v2"), "WebView2 UA");
        let (second_id, _, verify_url, _) = start_page_check(m.page_load_observed(second.clone()));
        assert!(second_id > first_id);
        assert_eq!(verify_url, home());
        let passed = m.check_finished(second_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Verifying);
        assert_eq!(passed.status.error, None);
        assert!(!passed.close_window);
        assert!(!passed.auto_close);
        assert_eq!(m.last_verified_session(), Some(second.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert!(!m.auto_close());
        assert!(m.window_is_open());
        // 같은 세션이므로 닫을 때 추가 확인 없이 ready.
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let outcome = m.finalize_close(Some(second));
        assert_eq!(expect_close_now(outcome).state, ClearanceState::Ready);
    }

    #[test]
    fn manual_window_pass_returns_to_verifying_and_keeps_the_window_open() {
        let mut m = machine();
        let (target, auto_close) = open_window(&mut m);
        assert_eq!(target, home());
        assert!(!auto_close);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, _, verify_url, _) =
            start_page_check(m.page_load_observed(observation.clone()));
        assert_eq!(verify_url, home());

        let before = m.status();
        assert_eq!(before.state, ClearanceState::Checking);
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Verifying);
        assert_eq!(outcome.status.error, None);
        assert!(!outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_status_changed(&before, &outcome.status);
        assert!(m.window_is_open());
        assert!(!m.auto_close());
        assert_eq!(m.last_verified_session(), Some(observation.session()));
        assert_eq!(m.pending_challenge_url(), None);

        // 바로 닫으라고 하지 않는다. 사용자가 닫으면 최종 확인 단계로 간다.
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let outcome = m.finalize_close(Some(observation));
        assert_eq!(expect_close_now(outcome).state, ClearanceState::Ready);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn page_load_non_challenge_error_sets_failed_and_a_new_check_clears_it() {
        let mut m = machine();
        open_window(&mut m);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_page_check(m.page_load_observed(observation));
        let outcome = m.check_finished(
            check_id,
            Err(TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(30)),
            }),
        );
        assert_eq!(outcome.status.state, ClearanceState::Failed);
        let error = assert_failed(&outcome.status, ErrorCode::RateLimited);
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after_seconds, Some(30));
        assert!(!outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert!(m.window_is_open());

        // 같은 cf 값 재로드로는 다시 확인하지 않으므로 failed가 유지된다.
        assert!(matches!(
            m.page_load_observed(with_cf(Some("v1"), "WebView2 UA")),
            PageLoadOutcome::NoCheck
        ));
        assert_eq!(m.status().state, ClearanceState::Failed);

        // cf 값이 바뀌면 새 확인 → checking(error None)
        let (new_id, ..) =
            start_page_check(m.page_load_observed(with_cf(Some("v2"), "WebView2 UA")));
        assert!(new_id > check_id);
        assert_eq!(m.status().state, ClearanceState::Checking);
        assert_eq!(m.status().error, None);
        let json = serde_json::to_value(m.status()).unwrap();
        assert!(!json.as_object().unwrap().contains_key("error"));
    }

    #[test]
    fn page_load_observations_are_ignored_when_closed_or_closing() {
        let mut m = machine();
        assert_eq!(
            m.page_load_observed(with_cf(Some("v1"), "UA")),
            PageLoadOutcome::Ignored
        );
        assert_eq!(m.status().revision, 0);

        open_window(&mut m);
        let before_close = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        assert_eq!(
            m.page_load_observed(with_cf(Some("v1"), "UA")),
            PageLoadOutcome::Ignored
        );
        assert_same_status(&before_close, &m.status());

        let (check_id, ..) = start_close_check(m.finalize_close(Some(with_cf(Some("v1"), "UA"))));
        assert_eq!(
            m.page_load_observed(with_cf(Some("v2"), "UA")),
            PageLoadOutcome::Ignored
        );
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert!(outcome.close_window);

        // 최종 결과 뒤 자동 닫힘 단계(창이 아직 닫히기 전)에서도 무시.
        assert_eq!(
            m.page_load_observed(with_cf(Some("v3"), "UA")),
            PageLoadOutcome::Ignored
        );
        assert_eq!(m.status().state, ClearanceState::Ready);
        m.window_closed();
        assert_eq!(
            m.page_load_observed(with_cf(Some("v3"), "UA")),
            PageLoadOutcome::Ignored
        );
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    // -----------------------------------------------------------------
    // 닫기
    // -----------------------------------------------------------------

    #[test]
    fn closing_without_cookies_restores_idle_and_required_before_open_states() {
        // idle → verifying → 쿠키 없음 → idle
        let mut m = machine();
        let (target, auto_close) = open_window(&mut m);
        assert_eq!(target, home());
        assert!(!auto_close);
        assert_eq!(m.status().revision, 1);
        let before_close = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        assert_same_status(&before_close, &m.status());
        let CloseOutcome::CloseNow { status } = m.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Idle);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 2);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        assert_eq!(m.window_closed().state, ClearanceState::Idle);
        assert_eq!(m.status().state, ClearanceState::Idle);
        assert_eq!(m.status().revision, 2);

        // required(pending 챌린지) → verifying → 쿠키 없음 → required
        let mut required = machine();
        required.challenge_received(challenged());
        let (target, auto_close) = open_window(&mut required);
        assert_eq!(target, challenged());
        assert!(auto_close);
        let revision_before = required.status().revision;
        assert_eq!(
            required.close_requested(),
            CloseRequestOutcome::ReadFinalSession
        );
        let CloseOutcome::CloseNow { status } = required.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, revision_before + 1);
        assert_eq!(required.pending_challenge_url(), Some(&challenged()));
        assert_eq!(required.close_requested(), CloseRequestOutcome::AllowClose);
        assert_eq!(required.window_closed().state, ClearanceState::Required);
    }

    #[test]
    fn closing_without_cookies_restores_ready_and_failed_before_open_states() {
        // ready → 직접 연 창 → 쿠키 없음 → ready (last_verified 유지)
        let mut ready = machine();
        pass_auto_close_window(&mut ready);
        open_window(&mut ready);
        let verified_before = ready
            .last_verified_session()
            .cloned()
            .expect("last verified saved");
        let before = ready.status();
        assert_eq!(before.state, ClearanceState::Verifying);
        assert_eq!(
            ready.close_requested(),
            CloseRequestOutcome::ReadFinalSession
        );
        let CloseOutcome::CloseNow { status } = ready.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Ready);
        assert_eq!(status.error, None);
        assert_status_changed(&before, &status);
        assert_eq!(ready.last_verified_session(), Some(&verified_before));
        ready.window_closed();
        assert_eq!(ready.status().state, ClearanceState::Ready);

        // failed → 직접 연 창 → 쿠키 없음 → failed (같은 오류 유지)
        let mut failed = machine();
        let old_error = fail_manual_window(&mut failed);
        open_window(&mut failed);
        let before = failed.status();
        assert_eq!(before.state, ClearanceState::Verifying);
        assert_eq!(
            failed.close_requested(),
            CloseRequestOutcome::ReadFinalSession
        );
        let CloseOutcome::CloseNow { status } = failed.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Failed);
        assert_eq!(status.error, Some(old_error.clone()));
        assert_status_changed(&before, &status);
        failed.window_closed();
        assert_eq!(failed.status().state, ClearanceState::Failed);
        assert_eq!(failed.status().error, Some(old_error));
    }

    #[test]
    fn closing_with_an_empty_cookie_session_is_treated_as_no_cookies() {
        let mut m = machine();
        open_window(&mut m);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let empty = ObservedSession::new(
            ClearanceSession::new(Vec::<(String, String)>::new(), "WebView2 UA"),
            None,
        );
        assert!(!empty.session().has_cookies());
        let CloseOutcome::CloseNow { status } = m.finalize_close(Some(empty)) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Idle);
        assert_eq!(status.error, None);
        assert_eq!(m.last_verified_session(), None);
    }

    #[test]
    fn closing_without_cookies_cancels_an_in_flight_check_and_restores_the_before_open_snapshot() {
        let mut m = machine();
        open_window(&mut m);
        let (check_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        assert_eq!(m.status().revision, 2);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let CloseOutcome::CloseNow { status } = m.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Idle);
        assert_eq!(status.revision, 3);

        let late = m.check_finished(check_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Idle);
        assert!(!late.close_window);
        assert!(late.next_check.is_none());
        assert_eq!(m.status().revision, 3);
        assert_eq!(m.last_verified_session(), None);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Idle);

        // 수동 창이 인증 중 챌린지를 받아 pending이 생겼어도, 쿠키 없이 닫으면
        // 열기 전 스냅샷(idle, pending 없음)으로 복원한다.
        let mut snapshot = machine();
        open_window(&mut snapshot);
        let (check_id, ..) =
            start_page_check(snapshot.page_load_observed(with_cf(Some("v1"), "UA")));
        let challenged_outcome = snapshot.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(challenged_outcome.status.state, ClearanceState::Verifying);
        assert_eq!(snapshot.pending_challenge_url(), Some(&challenged()));
        assert!(!snapshot.auto_close());
        assert_eq!(
            snapshot.close_requested(),
            CloseRequestOutcome::ReadFinalSession
        );
        let CloseOutcome::CloseNow { status } = snapshot.finalize_close(None) else {
            panic!("expected CloseNow");
        };
        assert_eq!(status.state, ClearanceState::Idle);
        assert_eq!(status.error, None);
        assert_eq!(snapshot.pending_challenge_url(), None);
        snapshot.window_closed();
        assert_eq!(snapshot.status().state, ClearanceState::Idle);
        assert_eq!(snapshot.pending_challenge_url(), None);
    }

    #[test]
    fn closing_with_the_same_verified_session_becomes_ready_without_another_check() {
        let mut m = machine();
        open_window(&mut m);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_page_check(m.page_load_observed(observation.clone()));
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Verifying);
        assert_eq!(m.last_verified_session(), Some(observation.session()));

        let before_close = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let outcome = m.finalize_close(Some(observation.clone()));
        let CloseOutcome::CloseNow { status } = outcome else {
            panic!("expected CloseNow, got {outcome:?}");
        };
        assert_eq!(status.state, ClearanceState::Ready);
        assert_eq!(status.error, None);
        assert_status_changed(&before_close, &status);
        assert_eq!(m.last_verified_session(), Some(observation.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn closing_with_a_changed_session_runs_one_final_check_and_becomes_ready_on_pass() {
        let mut m = machine();
        open_window(&mut m);
        let first = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, ..) = start_page_check(m.page_load_observed(first.clone()));
        assert_eq!(
            m.check_finished(first_id, Ok(())).status.state,
            ClearanceState::Verifying
        );

        let before_close = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let changed = with_cf(Some("v2"), "WebView2 UA");
        let outcome = m.finalize_close(Some(changed.clone()));
        let (final_id, session, verify_url, status) = start_close_check(outcome);
        assert!(final_id > first_id);
        assert_eq!(session, *changed.session());
        assert_eq!(verify_url, home());
        assert_eq!(status.state, ClearanceState::Checking);
        assert_eq!(status.error, None);
        assert_status_changed(&before_close, &status);
        assert_eq!(m.close_requested(), CloseRequestOutcome::Wait);

        // 오래된 첫 확인 결과가 늦게 와도 무시된다.
        let stale = m.check_finished(first_id, Ok(()));
        assert_eq!(stale.status.state, ClearanceState::Checking);
        assert!(!stale.close_window);
        assert!(stale.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(first.session()));

        let outcome = m.check_finished(final_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(changed.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn final_close_table_pass_becomes_ready_and_closes_the_window() {
        let mut m = machine();
        m.challenge_received(challenged());
        let (target, auto_close) = open_window(&mut m);
        assert_eq!(target, challenged());
        assert!(auto_close);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let outcome = m.finalize_close(Some(observation.clone()));
        let (check_id, session, verify_url, status) = start_close_check(outcome);
        assert_eq!(session, *observation.session());
        assert_eq!(verify_url, challenged());
        assert_eq!(status.state, ClearanceState::Checking);

        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(observation.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        assert_eq!(
            m.page_load_observed(with_cf(Some("v2"), "WebView2 UA")),
            PageLoadOutcome::Ignored
        );
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn final_close_table_challenge_with_cf_clearance_cookie_fails_with_challenge_required() {
        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let outcome = m.finalize_close(Some(with_cf(Some("v1"), "WebView2 UA")));
        let (check_id, ..) = start_close_check(outcome);
        let outcome = m.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        let error = assert_failed(&outcome.status, ErrorCode::ChallengeRequired);
        assert_eq!(error.status, None);
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert_eq!(m.last_verified_session(), None);
        assert_eq!(m.pending_challenge_url(), Some(&challenged()));
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        let closed = m.status();
        assert_eq!(closed.state, ClearanceState::Failed);
        assert_eq!(
            closed.error.as_ref().map(|error| error.code),
            Some(ErrorCode::ChallengeRequired)
        );
        // 실패했지만 pending 챌린지가 남아 있으므로 다시 열면 그 URL로 auto_close.
        assert_eq!(open_plan(&mut m), (challenged(), true));
    }

    #[test]
    fn final_close_table_challenge_without_cf_clearance_cookie_becomes_required_at_the_challenge_url(
    ) {
        // 챌린지 없이 직접 연 창이라 pending 챌린지 URL이 없다.
        let mut m = machine();
        open_window(&mut m);
        let before = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        // 쿠키는 있지만 cf_clearance가 없는 후보.
        let outcome = m.finalize_close(Some(with_cf(None, "WebView2 UA")));
        let (check_id, _, verify_url, _) = start_close_check(outcome);
        assert_eq!(verify_url, home());
        let challenge_url =
            url("https://hentaipaw.com/cdn-cgi/challenge-platform/h/b/orchestrate/chl_page/v1");
        let outcome = m.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenge_url.clone())),
        );
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.pending_challenge_url(), Some(&challenge_url));
        assert_eq!(m.last_verified_session(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Required);
        assert_eq!(m.status().error, None);
        assert_status_changed(&before, &m.status());

        // 다음 열기 대상은 오류 URL이고 auto_close=true.
        let (target, auto_close) = open_plan(&mut m);
        assert_eq!(target, challenge_url);
        assert!(auto_close);
        let status = m.window_opened();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert!(m.auto_close());
    }

    #[test]
    fn final_close_table_other_errors_fail_with_the_mapped_error_code() {
        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let outcome = m.finalize_close(Some(with_cf(Some("v1"), "WebView2 UA")));
        let (check_id, ..) = start_close_check(outcome);
        let outcome = m.check_finished(check_id, Err(TransportError::AccessDenied));
        let error = assert_failed(&outcome.status, ErrorCode::AccessDenied);
        assert_eq!(error.status, Some(403));
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), None);
        // 원래 pending 챌린지 URL은 유지된다.
        assert_eq!(m.pending_challenge_url(), Some(&challenged()));
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Failed);
        assert_eq!(
            m.status().error.as_ref().map(|error| error.code),
            Some(ErrorCode::AccessDenied)
        );
        assert_eq!(open_plan(&mut m), (challenged(), true));
    }

    #[test]
    fn auto_close_on_pass_marks_close_now_and_close_requested_allows_close_without_more_checks() {
        let mut m = machine();
        m.challenge_received(challenged());
        let (_, auto_close) = open_window(&mut m);
        assert!(auto_close);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, _, verify_url, _) =
            start_page_check(m.page_load_observed(observation.clone()));
        assert_eq!(verify_url, challenged());

        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert!(m.window_is_open());

        let before = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        assert_same_status(&before, &m.status());

        // 자동 닫힘 단계에서는 페이지 로드도 확인 결과도 더 이상 받지 않는다.
        assert_eq!(
            m.page_load_observed(with_cf(Some("v2"), "WebView2 UA")),
            PageLoadOutcome::Ignored
        );
        let duplicate = m.check_finished(check_id, Ok(()));
        assert_eq!(duplicate.status, before);
        assert!(!duplicate.close_window);
        assert_eq!(m.status().revision, before.revision);

        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
        assert_eq!(m.status().revision, before.revision);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
    }

    #[test]
    fn close_requested_supersedes_running_and_queued_page_load_checks() {
        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        let first = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, ..) = start_page_check(m.page_load_observed(first));
        assert_eq!(m.status().state, ClearanceState::Checking);
        let queued_observation = with_cf(Some("v2"), "WebView2 UA");
        assert!(matches!(
            m.page_load_observed(queued_observation),
            PageLoadOutcome::Queued { .. }
        ));

        let before_close = m.status();
        assert_eq!(before_close.state, ClearanceState::Checking);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        assert_same_status(&before_close, &m.status());
        assert_eq!(m.close_requested(), CloseRequestOutcome::Wait);

        // 진행 중이던 page-load 확인이 늦게 끝나도 무시되고, 대기 후보도 시작되지 않는다.
        let late = m.check_finished(first_id, Err(TransportError::AccessDenied));
        assert_same_status(&before_close, &late.status);
        assert!(!late.close_window);
        assert!(late.next_check.is_none());

        let final_observation = with_cf(Some("v3"), "WebView2 UA");
        let outcome = m.finalize_close(Some(final_observation.clone()));
        let (final_id, session, verify_url, status) = start_close_check(outcome);
        assert!(final_id > first_id);
        assert_eq!(session, *final_observation.session());
        assert_eq!(verify_url, challenged());
        assert_eq!(status.state, ClearanceState::Checking);
        assert_eq!(status.revision, before_close.revision);
        assert_eq!(m.close_requested(), CloseRequestOutcome::Wait);

        // 이전 page-load 확인이 최종 확인 중에 또 와도 무시된다.
        let late_again = m.check_finished(first_id, Ok(()));
        assert_eq!(late_again.status.state, ClearanceState::Checking);
        assert!(late_again.next_check.is_none());
        assert!(!late_again.close_window);

        // 최종 확인 실패 → failed, 그래도 창은 닫는다.
        let outcome = m.check_finished(final_id, Err(TransportError::AccessDenied));
        assert_eq!(outcome.status.state, ClearanceState::Failed);
        assert_eq!(
            outcome.status.error.as_ref().map(|error| error.code),
            Some(ErrorCode::AccessDenied)
        );
        assert!(outcome.close_window);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Failed);
    }

    #[test]
    fn duplicate_close_and_finalize_calls_wait_for_the_pending_final_check() {
        let mut m = machine();
        open_window(&mut m);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_close_check(m.finalize_close(Some(observation.clone())));
        let pending = m.status();
        assert_eq!(m.close_requested(), CloseRequestOutcome::Wait);
        match m.finalize_close(Some(observation)) {
            CloseOutcome::Wait { status } => assert_eq!(status, pending),
            other => panic!("expected Wait, got {other:?}"),
        }
        assert_eq!(m.status(), pending);
        let outcome = m.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert!(outcome.close_window);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
    }

    // -----------------------------------------------------------------
    // 창 소멸 / 정상 닫힘
    // -----------------------------------------------------------------

    #[test]
    fn window_destroyed_cleans_up_verifying_and_checking_to_required_or_idle() {
        // 챌린지로 연 창(verifying, pending 있음) → required
        let mut challenged_window = machine();
        challenged_window.challenge_received(challenged());
        open_window(&mut challenged_window);
        let before = challenged_window.status();
        let after = challenged_window.window_destroyed();
        assert_status_changed(&before, &after);
        assert_eq!(after.state, ClearanceState::Required);
        assert_eq!(after.error, None);
        assert!(!challenged_window.window_is_open());
        assert_eq!(
            challenged_window.pending_challenge_url(),
            Some(&challenged())
        );
        assert_eq!(challenged_window.verification_url(), None);
        assert!(!challenged_window.auto_close());

        // 직접 연 창(verifying, pending 없음) → idle
        let mut manual = machine();
        open_window(&mut manual);
        let before = manual.status();
        let after = manual.window_destroyed();
        assert_status_changed(&before, &after);
        assert_eq!(after.state, ClearanceState::Idle);
        assert_eq!(after.error, None);

        // checking 중 파괴: pending 있으면 required, 늦은 결과는 무시
        let mut checking = machine();
        checking.challenge_received(challenged());
        open_window(&mut checking);
        let (check_id, ..) =
            start_page_check(checking.page_load_observed(with_cf(Some("v1"), "UA")));
        let before = checking.status();
        let after = checking.window_destroyed();
        assert_eq!(after.state, ClearanceState::Required);
        assert_eq!(after.error, None);
        assert_status_changed(&before, &after);
        let late = checking.check_finished(check_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Required);
        assert!(!late.close_window);
        assert!(late.next_check.is_none());
        assert_eq!(checking.status().revision, after.revision);
        assert_eq!(checking.last_verified_session(), None);

        // checking 중 파괴: pending 없으면 idle
        let mut plain = machine();
        open_window(&mut plain);
        let (check_id, ..) = start_page_check(plain.page_load_observed(with_cf(Some("v1"), "UA")));
        let after = plain.window_destroyed();
        assert_eq!(after.state, ClearanceState::Idle);
        let late = plain.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_eq!(late.status.state, ClearanceState::Idle);
        assert!(late.status.error.is_none());
    }

    #[test]
    fn window_destroyed_keeps_ready_and_failed_and_discards_queued_candidates() {
        // 자동 닫힘 통과 직후 ready → 파괴되어도 ready
        let mut ready = machine();
        ready.challenge_received(challenged());
        open_window(&mut ready);
        let (check_id, ..) = start_page_check(ready.page_load_observed(with_cf(Some("v1"), "UA")));
        let outcome = ready.check_finished(check_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        let before = ready.status();
        let after = ready.window_destroyed();
        assert_same_status(&before, &after);
        assert_eq!(after.state, ClearanceState::Ready);
        assert!(!ready.window_is_open());

        // failed → 파괴되어도 같은 오류 유지
        let mut failed = machine();
        let error = fail_manual_window(&mut failed);
        let before = failed.status();
        let after = failed.window_destroyed();
        assert_same_status(&before, &after);
        assert_eq!(after.state, ClearanceState::Failed);
        assert_eq!(after.error, Some(error));

        // queued 후보가 있어도 파괴 시 모두 버리고 늦은 결과를 무시한다.
        let mut queued = machine();
        open_window(&mut queued);
        let (first_id, ..) = start_page_check(queued.page_load_observed(with_cf(Some("v1"), "UA")));
        assert!(matches!(
            queued.page_load_observed(with_cf(Some("v2"), "UA")),
            PageLoadOutcome::Queued { .. }
        ));
        let after = queued.window_destroyed();
        assert_eq!(after.state, ClearanceState::Idle);
        let late = queued.check_finished(first_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Idle);
        assert!(late.next_check.is_none());
        assert!(!late.close_window);
        assert_eq!(queued.last_verified_session(), None);
    }

    #[test]
    fn closed_checking_window_can_be_reopened_while_the_final_check_still_applies() {
        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        let first = with_cf(Some("v1"), "WebView2 UA");
        let (first_id, ..) = start_page_check(m.page_load_observed(first));
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let final_observation = with_cf(Some("v2"), "WebView2 UA");
        let (final_id, ..) = start_close_check(m.finalize_close(Some(final_observation.clone())));
        assert!(final_id > first_id);

        // 최종 확인 결과를 기다리지 않고 창이 먼저 정상적으로 닫힌다.
        let before = m.status();
        let after = m.window_closed();
        assert_eq!(after.state, ClearanceState::Checking);
        assert_eq!(after, before);
        assert!(!m.window_is_open());
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);

        // checking 중 창이 닫혀 있어도 다시 열 수 있다. 상태는 checking 유지.
        let (target, auto_close) = open_plan(&mut m);
        assert_eq!(target, challenged());
        assert!(auto_close);
        assert_eq!(m.status(), before);
        let status = m.window_opened();
        assert_eq!(status.state, ClearanceState::Checking);
        assert_eq!(status, before);
        assert!(m.window_is_open());
        assert!(m.auto_close());

        // 이전 page-load 확인이 늦게 끝나도 무시된다.
        let late = m.check_finished(first_id, Err(TransportError::AccessDenied));
        assert_eq!(late.status.state, ClearanceState::Checking);
        assert_eq!(late.status.error, None);
        assert!(late.next_check.is_none());
        assert!(!late.close_window);
        assert_eq!(m.status().revision, before.revision);

        // 최종 확인 결과가 적용되고 창을 닫는다.
        let outcome = m.check_finished(final_id, Ok(()));
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert!(outcome.close_window);
        assert!(!outcome.auto_close);
        assert!(outcome.next_check.is_none());
        assert_eq!(m.last_verified_session(), Some(final_observation.session()));
        assert_eq!(m.pending_challenge_url(), None);
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Ready);
    }

    #[test]
    fn closed_checking_window_applies_a_final_failure() {
        let mut m = machine();
        open_window(&mut m);
        assert_eq!(m.close_requested(), CloseRequestOutcome::ReadFinalSession);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_close_check(m.finalize_close(Some(observation)));
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Checking);
        assert!(!m.window_is_open());

        let outcome = m.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_eq!(outcome.status.state, ClearanceState::Failed);
        assert_eq!(
            outcome.status.error.as_ref().map(|error| error.code),
            Some(ErrorCode::AccessDenied)
        );
        assert!(outcome.close_window);
        assert!(!m.window_is_open());
        assert_eq!(m.close_requested(), CloseRequestOutcome::AllowClose);
        m.window_closed();
        assert_eq!(m.status().state, ClearanceState::Failed);
    }

    #[test]
    fn check_finished_ignores_unknown_stale_and_duplicate_check_ids() {
        let mut fresh = machine();
        let outcome = fresh.check_finished(1, Ok(()));
        assert_eq!(outcome.status, ClearanceStatus::initial());
        assert!(!outcome.close_window);
        assert!(outcome.next_check.is_none());

        let mut m = machine();
        open_window(&mut m);
        let observation = with_cf(Some("v1"), "WebView2 UA");
        let (check_id, ..) = start_page_check(m.page_load_observed(observation));
        let checking = m.status();
        let unknown = m.check_finished(check_id + 100, Err(TransportError::AccessDenied));
        assert_eq!(unknown.status, checking);
        assert!(!unknown.close_window);
        assert!(unknown.next_check.is_none());
        assert_eq!(m.status(), checking);

        let applied = m.check_finished(check_id, Ok(()));
        assert_eq!(applied.status.state, ClearanceState::Verifying);
        let after = m.status();
        let duplicate = m.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_same_status(&after, &duplicate.status);
        assert!(!duplicate.close_window);
        assert!(duplicate.next_check.is_none());
    }

    // -----------------------------------------------------------------
    // 오류 매핑 / 보안 / 관찰값
    // -----------------------------------------------------------------

    #[test]
    fn transport_errors_map_to_contract_codes_without_leaking_cookie_material() {
        let secret = "cf_clearance=super-secret-cookie; __cf_bm=another-secret";
        let cases: Vec<(TransportError, ErrorCode, Option<u16>, Option<u64>)> = vec![
            (
                TransportError::ChallengeRequired(challenged()),
                ErrorCode::ChallengeRequired,
                None,
                None,
            ),
            (
                TransportError::AccessDenied,
                ErrorCode::AccessDenied,
                Some(403),
                None,
            ),
            (
                TransportError::ConnectionResetExhausted,
                ErrorCode::ConnectionResetExhausted,
                None,
                None,
            ),
            (
                TransportError::RateLimited {
                    retry_after: Some(Duration::from_secs(12)),
                },
                ErrorCode::RateLimited,
                Some(429),
                Some(12),
            ),
            (
                TransportError::RateLimited { retry_after: None },
                ErrorCode::RateLimited,
                Some(429),
                None,
            ),
            (
                TransportError::NotFound,
                ErrorCode::NotFound,
                Some(404),
                None,
            ),
            (
                TransportError::UnexpectedContent(secret.to_string()),
                ErrorCode::UnexpectedContent,
                None,
                None,
            ),
            (
                TransportError::HttpError { status: 503 },
                ErrorCode::HttpError,
                Some(503),
                None,
            ),
            (
                TransportError::RequestFailed(secret.to_string()),
                ErrorCode::NetworkError,
                None,
                None,
            ),
        ];
        for (transport, code, status, retry_after) in cases {
            let error = clearance_error(transport);
            assert_eq!(error.code, code);
            assert_eq!(error.status, status, "status for {code:?}");
            assert_eq!(error.retry_after_seconds, retry_after, "retry for {code:?}");
            assert_eq!(error.path, None);
            assert_eq!(error.slide_index, None);
            assert!(!error.message.is_empty());
            assert!(
                error.message.is_ascii(),
                "messages are English: {}",
                error.message
            );
            for needle in ["cf_clearance", "__cf_bm", "super-secret", "another-secret"] {
                assert!(
                    !error.message.contains(needle),
                    "error message leaked {needle}: {}",
                    error.message
                );
            }
        }
    }

    #[test]
    fn failed_error_is_cleared_and_never_serialized_outside_failed() {
        let mut m = machine();
        open_window(&mut m);
        let (check_id, ..) = start_page_check(m.page_load_observed(with_cf(Some("v1"), "UA")));
        let failed = m
            .check_finished(check_id, Err(TransportError::AccessDenied))
            .status;
        assert_eq!(failed.state, ClearanceState::Failed);
        assert!(failed.error.is_some());
        m.window_destroyed();
        let next = m.challenge_received(challenged());
        assert_eq!(next.state, ClearanceState::Required);
        assert_eq!(next.error, None);
        assert!(next.revision > failed.revision);
        let json = serde_json::to_value(&next).unwrap();
        assert!(!json.as_object().unwrap().contains_key("error"));
    }

    #[test]
    fn observed_session_from_cookies_extracts_cf_clearance_and_rejects_empty_jar() {
        assert!(ObservedSession::from_cookies(&[], "WebView2 UA").is_none());

        let without_cf = observed_from(&[("__cf_bm", "pre-auth")], "WebView2 UA");
        assert_eq!(without_cf.cf_clearance(), None);
        assert!(without_cf.session().has_cookies());

        let pairs = vec![
            ("__cf_bm".to_string(), "pre-auth".to_string()),
            ("cf_clearance".to_string(), "v1".to_string()),
        ];
        let observed =
            ObservedSession::from_cookies(&pairs, "WebView2 UA").expect("cookies present");
        assert_eq!(observed.cf_clearance(), Some("v1"));
        assert_eq!(
            observed.session(),
            &ClearanceSession::new(pairs, "WebView2 UA")
        );

        let explicit = ObservedSession::new(
            ClearanceSession::new([("a", "b")], "ua"),
            Some("explicit-value".to_string()),
        );
        assert_eq!(explicit.cf_clearance(), Some("explicit-value"));
        assert_eq!(explicit.session().user_agent(), "ua");
    }

    #[test]
    fn debug_formatting_and_status_json_never_expose_cookie_names_or_values() {
        let pairs = vec![
            (
                "cf_clearance".to_string(),
                "super-secret-cf-value".to_string(),
            ),
            ("__cf_bm".to_string(), "secret-bm-value".to_string()),
            ("sessionid".to_string(), "secret-session-value".to_string()),
        ];
        let observed =
            ObservedSession::from_cookies(&pairs, "WebView2 UA").expect("cookies present");
        let secrets = [
            "cf_clearance",
            "super-secret-cf-value",
            "__cf_bm",
            "secret-bm-value",
            "sessionid",
            "secret-session-value",
        ];

        let debug = format!("{observed:?}");
        for needle in secrets {
            assert!(
                !debug.contains(needle),
                "ObservedSession Debug leaked {needle}: {debug}"
            );
        }
        assert!(debug.contains("redacted"), "{debug}");

        let mut m = machine();
        m.challenge_received(challenged());
        open_window(&mut m);
        let outcome = m.page_load_observed(observed);
        let debug = format!("{outcome:?}");
        for needle in secrets {
            assert!(
                !debug.contains(needle),
                "outcome Debug leaked {needle}: {debug}"
            );
        }
        let PageLoadOutcome::StartCheck { status, .. } = outcome else {
            panic!("expected StartCheck");
        };
        let json = serde_json::to_string(&status).unwrap();
        for needle in secrets {
            assert!(
                !json.contains(needle),
                "status JSON leaked {needle}: {json}"
            );
        }

        let error = clearance_error(TransportError::RequestFailed(
            "cf_clearance=super-secret-cf-value".to_string(),
        ));
        let debug = format!("{error:?}");
        assert!(!debug.contains("super-secret-cf-value"), "{debug}");
        assert!(!debug.contains("cf_clearance"), "{debug}");
    }
}
