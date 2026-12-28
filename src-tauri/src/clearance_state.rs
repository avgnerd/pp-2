//! Clearance 상태 기계 — 셸이 실행할 상태와 지시를 정하는 순수 모듈.
//!
//! Tauri·WebView2·창 생성에 의존하지 않는다. 셸은 이 모듈이 돌려주는 지시(확인
//! 시작, 창 닫기)를 실행하고 결과를 다시 넘긴다. 쿠키 원문은 `Debug`, 오류
//! 메시지, 직렬화 어디에도 드러나지 않으며 화면에는 [`ClearanceStatus`]만
//! 나간다.
//!
//! 규칙 요약:
//!
//! - 챌린지를 받으면 챌린지 URL을 기록하고 마지막 통과 세션 기록을 지운다. 창이
//!   닫혀 있으면 `required`, 창이 열려 있으면 `verifying`으로 가며,
//!   `verifying`·`checking`에서는 URL만 기록하고 상태와 revision은 그대로 둔다.
//! - 창을 열면 `verifying`이 되고 이전 확인은 취소된다. 창이 열린 뒤 받은
//!   챌린지는 다음 확인 URL이 되며, 쿠키 없이 닫으면 `required`로 간다.
//! - 창이 열려 있는 동안에는 `cf_clearance`가 새로 생기거나 바뀐 경우에만
//!   확인한다(인증 전 쿠키만으로는 확인하지 않는다). 통과하면 창을 연 이유와
//!   관계없이 `ready`이며, 챌린지 때문에 연 창만 저절로 닫는다.
//! - 확인은 URL 하나를 한 번 확인하고 끝난다. 확인 중 받은 챌린지는 기록만
//!   남기고 상태와 revision을 바꾸지 않는다. 통과하면 기록을 지우고 `ready`가
//!   되며, 통과하지 못하면 기록이 남아 다음 확인과 창 열기에 쓰인다.
//! - 닫기를 요청하면 창을 즉시 숨기고 쿠키·User-Agent를 읽은 뒤 창을 없앤다.
//!   확인은 창이 없는 상태에서 돌고, 결과는 계약 표(통과 → `ready`, 챌린지와
//!   `cf_clearance` → `failed`, 챌린지와 `cf_clearance` 없음 → `required`,
//!   그 밖의 오류 → `failed`, 쿠키 없음 → 창을 열기 전 상태)를 따른다.
//! - 새 확인은 이전 확인을 대체한다. 늦게 도착한 결과는 확인 번호로 버린다.

use std::fmt;

use hentaipaw_engine::{ClearanceSession, EngineError, ErrorCode, TransportError, Url};
use serde::{Deserialize, Serialize};

/// 확인 실패를 화면용 오류로 바꿀 때 메시지에 넣는 대상.
const VERIFICATION_SUBJECT: &str = "clearance verification";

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

/// CloseRequested를 받은 셸이 할 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseRequest {
    /// 창이 없으면 그대로 닫게 둔다.
    Allow,
    /// 창을 즉시 숨기고 `verify_url`로 쿠키·User-Agent를 읽은 뒤 창을 없애고
    /// [`ClearanceMachine::finalize_close`]로 결과를 넘긴다.
    HideAndObserve { verify_url: Url },
}

/// 새로 만들 인증 창의 계획.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWindow {
    /// 창을 열 주소. 창을 연 뒤 챌린지를 기록하지 않았을 때 확인 주소로도 쓴다.
    pub url: Url,
    /// 챌린지를 받아서 연 창인지. 통과하면 저절로 닫는다.
    auto_close: bool,
}

/// [`ClearanceMachine::begin_open`]의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenPlan {
    /// 창이 이미 열려 있다. 앞으로 가져오기만 한다.
    FocusExisting,
    /// 셸이 이 창을 만들고 표시한 뒤 성공했을 때만
    /// [`ClearanceMachine::window_opened`]를 부른다. 만들거나 표시하지 못하면
    /// 아무것도 부르지 않는다(상태는 그대로다).
    Create(NewWindow),
}

/// 셸이 실행할 지시.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    /// 이전 확인은 취소하고 이 확인을 시작한다. 결과는 `check_id`로
    /// [`ClearanceMachine::check_finished`]에 넘긴다.
    StartCheck {
        check_id: u64,
        session: ClearanceSession,
        verify_url: Url,
    },
    /// 통과한 챌린지 창을 닫는다(창은 이미 기계에서 없는 것으로 처리됐다).
    CloseWindow,
}

/// 상태 전이의 결과. `instruction`이 있으면 셸이 실행한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub status: ClearanceStatus,
    pub instruction: Option<Instruction>,
    /// [`ClearanceMachine::check_finished`]가 받아들인 현재 확인의 결과인지.
    /// 취소되었거나 다른 확인으로 대체된 늦은 결과면 `false`다. 셸은 이 값이
    /// `true`이고 결과가 통과일 때만 세션을 설치한다.
    pub accepted: bool,
}

/// PageLoad Finished 또는 닫기 직전에 WebView2에서 읽은 쿠키+User-Agent 관찰값.
///
/// `cf_clearance`는 쿠키 쌍에서 찾은 그 쿠키의 값이다. `Debug`는 쿠키 이름과
/// 값을 드러내지 않는다.
#[derive(Clone)]
pub struct ObservedSession {
    session: ClearanceSession,
    cf_clearance: Option<String>,
}

impl ObservedSession {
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

/// 창을 열기 전의 상태. 쿠키 없이 닫을 때 이 상태로 돌아간다.
struct BeforeOpen {
    state: ClearanceState,
    error: Option<EngineError>,
    challenge_url: Option<Url>,
}

/// 열려 있는 인증 창 하나의 정보.
struct OpenWindow {
    /// 이 창에서 쿠키를 읽고 확인할 주소. 창을 연 뒤에는 바뀌지 않는다.
    verify_url: Url,
    auto_close: bool,
    before_open: BeforeOpen,
    /// 이 창에서 마지막으로 본 `cf_clearance` 값. 없으면 `None`.
    last_seen_cf_clearance: Option<String>,
    /// 이 창이 열린 뒤 사이트 출처의 챌린지를 받았는지. 쿠키 없이 창을 닫을
    /// 때 챌린지 기록을 열기 전 스냅샷으로 되돌리지 않기 위해 기억한다.
    challenge_recorded: bool,
}

/// 닫기를 시작한 창. 쿠키를 읽고 창을 없앤 뒤 [`ClearanceMachine::finalize_close`]가
/// 가져간다.
struct ClosingWindow {
    verify_url: Url,
    before_open: BeforeOpen,
    challenge_recorded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckPurpose {
    PageLoad,
    Final,
}

/// 진행 중인 확인 하나.
struct ActiveCheck {
    id: u64,
    session: ClearanceSession,
    /// 후보 쿠키에 `cf_clearance`가 있었는지. 최종 확인의 챌린지 분기에 쓴다.
    cf_clearance_present: bool,
    purpose: CheckPurpose,
}

/// Clearance 상태 기계.
///
/// 셸의 뮤텍스 안에서 동기적으로 호출한다. 모든 메서드는 `&mut self`이며,
/// 상태가 실제로 바뀔 때만 revision이 증가한다.
pub struct ClearanceMachine {
    status: ClearanceStatus,
    site_home: Url,
    /// 마지막으로 챌린지를 받은 URL. 통과하면 지운다.
    challenge_url: Option<Url>,
    window: Option<OpenWindow>,
    closing: Option<ClosingWindow>,
    check: Option<ActiveCheck>,
    last_verified: Option<ClearanceSession>,
    next_check_id: u64,
}

impl ClearanceMachine {
    /// `site_home`은 챌린지 없이 창을 열 때 쓸 사이트 첫 화면 URL이다.
    /// 초기 상태는 revision 0, `idle`, 오류 없음이다.
    pub fn new(site_home: Url) -> Self {
        Self {
            status: ClearanceStatus::initial(),
            site_home,
            challenge_url: None,
            window: None,
            closing: None,
            check: None,
            last_verified: None,
            next_check_id: 0,
        }
    }

    /// 현재 화면용 상태 복제본.
    pub fn status(&self) -> ClearanceStatus {
        self.status.clone()
    }

    /// 열려 있는 창의 확인 URL. 쿠키를 읽을 주소로 쓴다.
    ///
    /// 창을 연 뒤 사이트 출처의 챌린지를 받았으면 그 기록한 URL을 먼저 쓴다.
    pub fn verification_url(&self) -> Option<&Url> {
        self.challenge_url
            .as_ref()
            .or_else(|| self.window.as_ref().map(|window| &window.verify_url))
    }

    /// `ClearanceProvider`가 받은 챌린지 URL을 기록한다.
    ///
    /// 엔진이 사이트 출처의 챌린지만 넘긴다. 마지막 통과 세션 기록을 지워 같은
    /// 쿠키로 닫아도 다시 확인하게 한다. `verifying`·`checking`에서는 상태와
    /// revision을 바꾸지 않고, 아직 챌린지 URL이 없을 때만 기록한다(먼저 챌린지를
    /// 받은 문서로 계속 확인한다). 그 밖에는 받은 URL로 기록을 바꾸고 창이 열려
    /// 있으면 `verifying`, 닫혀 있으면 `required`로 가며 오류는 지운다. 이미
    /// `required`이고 오류가 없으면 URL만 구체적으로 바꾸고 revision은 올리지
    /// 않는다.
    pub fn challenge_received(&mut self, challenged_url: Url) -> ClearanceStatus {
        let unsettled = matches!(
            self.status.state,
            ClearanceState::Verifying | ClearanceState::Checking
        );
        self.record_challenge(challenged_url, !unsettled);
        if unsettled {
            return self.status.clone();
        }
        let state = if self.window.is_some() {
            ClearanceState::Verifying
        } else {
            ClearanceState::Required
        };
        self.set_status(state, None);
        self.status.clone()
    }

    /// 사이트가 새 세션으로 다시 챌린지를 보내 인증이 받아들여지지 않았다.
    ///
    /// 챌린지 URL은 기록해 사용자가 창을 열 때 그 주소로 안내한다. 확인 중
    /// (`verifying`·`checking`)에는 URL만 기록하고 상태는 그대로 둔다. 그 밖에는
    /// `failed`로 가며 오류는 [`ErrorCode::ClearanceRejected`]다. 저절로 창을
    /// 다시 열지 않는 것은 셸이 엔진의 `rejected` 보류를 보고 정한다.
    pub fn challenge_rejected(&mut self, challenged_url: Url) -> ClearanceStatus {
        let unsettled = matches!(
            self.status.state,
            ClearanceState::Verifying | ClearanceState::Checking
        );
        self.record_challenge(challenged_url, !unsettled);
        if unsettled {
            return self.status.clone();
        }
        self.set_status(
            ClearanceState::Failed,
            Some(EngineError::new(
                ErrorCode::ClearanceRejected,
                "Clearance rejected: the site did not accept the renewed Clearance Session.",
            )),
        );
        self.status.clone()
    }

    /// 창 열기를 계획한다. **상태와 revision은 바꾸지 않는다.**
    ///
    /// 이미 창이 열려 있으면 앞으로 가져오기만 한다. 아니면 기록해 둔 챌린지
    /// URL(없으면 사이트 첫 화면)로 새 창을 계획하고, 챌린지 때문에 여는지
    /// (`auto_close`)를 정한다. 셸은 창 생성과 표시에 성공한 뒤에만
    /// [`ClearanceMachine::window_opened`]를 부른다.
    pub fn begin_open(&mut self) -> OpenPlan {
        if self.window.is_some() {
            return OpenPlan::FocusExisting;
        }
        let auto_close = self.challenge_url.is_some();
        let url = self
            .challenge_url
            .clone()
            .unwrap_or_else(|| self.site_home.clone());
        OpenPlan::Create(NewWindow { url, auto_close })
    }

    /// 창 생성과 표시가 성공한 뒤에만 호출한다.
    ///
    /// 창을 열기 전 상태를 기억하고 `verifying`(오류 없음)으로 간다. 진행 중이던
    /// 확인은 취소된다(늦은 결과는 확인 번호로 버린다).
    pub fn window_opened(&mut self, window: NewWindow) -> ClearanceStatus {
        let before_open = self.before_open_snapshot();
        self.window = Some(OpenWindow {
            verify_url: window.url,
            auto_close: window.auto_close,
            before_open,
            last_seen_cf_clearance: None,
            challenge_recorded: false,
        });
        self.closing = None;
        self.check = None;
        self.set_status(ClearanceState::Verifying, None);
        self.status.clone()
    }

    /// PageLoad Finished 때 읽은 쿠키+User-Agent 관찰값을 처리한다.
    ///
    /// 창이 열려 있는 동안에는 `cf_clearance`가 **새로 생기거나 값이 바뀐 경우에만**
    /// 확인한다. 인증 전 쿠키만 있거나(값이 없거나) 이미 본 값이면 확인하지 않고
    /// 상태도 바꾸지 않는다. 이미 통과한 세션과 같으면 확인하지 않는다.
    ///
    /// 확인이 이미 진행 중이어도 기다리지 않는다. 새 확인을 곧바로 시작하고 이전
    /// 확인은 대체된다. 확인할 주소는 기록한 챌린지 URL이 있으면 그것, 없으면
    /// 창을 열 때 정한 URL이다.
    pub fn page_load_observed(&mut self, observation: ObservedSession) -> Outcome {
        if self.window.is_none() {
            return self.outcome(None);
        }
        let cf_clearance = match &observation.cf_clearance {
            Some(value) => value.clone(),
            None => {
                self.window
                    .as_mut()
                    .expect("window was checked above")
                    .last_seen_cf_clearance = None;
                return self.outcome(None);
            }
        };
        let window = self.window.as_mut().expect("window was checked above");
        if window.last_seen_cf_clearance.as_deref() == Some(cf_clearance.as_str()) {
            return self.outcome(None);
        }
        window.last_seen_cf_clearance = Some(cf_clearance);
        if self.last_verified.as_ref() == Some(&observation.session) {
            return self.outcome(None);
        }
        let verify_url = self
            .verification_url()
            .expect("window was checked above")
            .clone();
        self.start_check(
            observation.session,
            true,
            CheckPurpose::PageLoad,
            verify_url,
        )
    }

    /// 진행 중이던 확인이 끝났을 때 호출한다.
    ///
    /// 지금 진행 중인 확인의 `check_id`가 아니면 늦게 도착한 결과이므로 버린다.
    /// 지금 진행 중인 확인의 결과면 [`Outcome::accepted`]가 `true`다. 셸은 이
    /// 값과 `Ok` 여부를 함께 보고 통과한 세션을 설치한다.
    pub fn check_finished(&mut self, check_id: u64, result: Result<(), TransportError>) -> Outcome {
        let matches_active = self
            .check
            .as_ref()
            .is_some_and(|active| active.id == check_id);
        if !matches_active {
            return self.outcome(None);
        }
        let active = self.check.take().expect("active check was matched above");
        let mut outcome = match active.purpose {
            CheckPurpose::PageLoad => self.finish_page_load_check(active, result),
            CheckPurpose::Final => self.finish_final_check(active, result),
        };
        outcome.accepted = true;
        outcome
    }

    /// CloseRequested 때 호출한다.
    ///
    /// 창이 있으면 이 창을 닫기 시작한다: 진행 중인 페이지 로드 확인을 버리고 창
    /// 정보를 `closing`으로 옮긴다. 셸은 돌려받은 `verify_url`로 쿠키·User-Agent를
    /// 읽고 창을 없앤 뒤 [`ClearanceMachine::finalize_close`]를 부른다. 돌려주는
    /// `verify_url`은 기록한 챌린지 URL이 있으면 그것, 없으면 창을 연 URL이다.
    /// 이 호출 자체는 상태와 revision을 바꾸지 않는다.
    pub fn close_requested(&mut self) -> CloseRequest {
        let Some(window) = self.window.take() else {
            return CloseRequest::Allow;
        };
        let verify_url = self
            .challenge_url
            .clone()
            .unwrap_or_else(|| window.verify_url.clone());
        self.check = None;
        self.closing = Some(ClosingWindow {
            verify_url: verify_url.clone(),
            before_open: window.before_open,
            challenge_recorded: window.challenge_recorded,
        });
        CloseRequest::HideAndObserve { verify_url }
    }

    /// 닫기 직후 셸이 읽은 최종 관찰값으로 닫기 결과를 정한다.
    ///
    /// 쿠키가 없으면 창을 열기 전 상태로 돌아간다. 다만 창이 열린 뒤 사이트
    /// 출처의 챌린지를 받았으면 그 기록을 유지하고 `required`로 간다. 이미
    /// 통과한 세션과 같으면 확인 없이 `ready`다. 다르면 기록한 챌린지 URL(없으면
    /// 창을 연 URL)로 최종 확인을 한 번 시작한다. 최종 확인은 통과하든 실패하든
    /// 창을 다시 열지 않는다.
    pub fn finalize_close(&mut self, observation: Option<ObservedSession>) -> Outcome {
        let closing = self.closing.take();
        self.window = None;
        self.check = None;
        let (closing_verify_url, closing_before_open, challenge_recorded) = match closing {
            Some(closing) => (
                Some(closing.verify_url),
                Some(closing.before_open),
                closing.challenge_recorded,
            ),
            None => (None, None, false),
        };
        let verify_url = self
            .challenge_url
            .clone()
            .or(closing_verify_url)
            .unwrap_or_else(|| self.site_home.clone());
        let observation = observation.filter(|observed| observed.session.has_cookies());
        let Some(ObservedSession {
            session,
            cf_clearance,
        }) = observation
        else {
            self.restore_before_open(closing_before_open, challenge_recorded);
            return self.outcome(None);
        };
        if self.last_verified.as_ref() == Some(&session) {
            self.challenge_url = None;
            self.set_status(ClearanceState::Ready, None);
            return self.outcome(None);
        }
        self.start_check(
            session,
            cf_clearance.is_some(),
            CheckPurpose::Final,
            verify_url,
        )
    }

    /// 창이 예상 밖으로 파괴되었을 때(OS/프로세스 종료 등) 호출한다.
    ///
    /// 창이 열려 있었을 때만 `Some`을 돌려준다: 진행 중인 확인을 버리고
    /// `verifying`·`checking`은 `required`/`idle`로 되돌리며, `ready`·`failed`는
    /// 유지한다. 닫기 흐름에서 이미 창을 넘긴 뒤의 파괴(또는 자동 닫힘)는
    /// `None`이며 진행 중인 최종 확인을 건드리지 않는다.
    pub fn window_destroyed(&mut self) -> Option<Outcome> {
        self.window.take()?;
        self.check = None;
        self.closing = None;
        if matches!(
            self.status.state,
            ClearanceState::Verifying | ClearanceState::Checking
        ) {
            let state = self.stable_state();
            self.set_status(state, None);
        }
        Some(self.outcome(None))
    }

    // ---------------------------------------------------------------------
    // 내부 구현
    // ---------------------------------------------------------------------

    /// 상태가 실제로 바뀔 때만 revision을 +1 한다. `error`는 `failed`일 때만 둔다.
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

    fn outcome(&self, instruction: Option<Instruction>) -> Outcome {
        Outcome {
            status: self.status.clone(),
            instruction,
            accepted: false,
        }
    }

    /// 창과 확인이 없는 안정 상태. 챌린지 기록이 있으면 `required`, 없으면 `idle`.
    fn stable_state(&self) -> ClearanceState {
        if self.challenge_url.is_some() {
            ClearanceState::Required
        } else {
            ClearanceState::Idle
        }
    }

    /// 창을 열기 전 상태 스냅샷. `verifying`·`checking`은 창/확인과 함께 사라지는
    /// 일시 상태이므로 챌린지 유무로 `required`/`idle`에 해당하는 안정 상태로
    /// 바꿔 기억한다.
    fn before_open_snapshot(&self) -> BeforeOpen {
        let (state, error) = if matches!(
            self.status.state,
            ClearanceState::Verifying | ClearanceState::Checking
        ) {
            (self.stable_state(), None)
        } else {
            (self.status.state, self.status.error.clone())
        };
        BeforeOpen {
            state,
            error,
            challenge_url: self.challenge_url.clone(),
        }
    }

    /// 쿠키 없이 닫을 때 창을 열기 전 상태로 돌아간다.
    ///
    /// 창이 열린 뒤 사이트 출처의 챌린지를 받았으면 그 기록을 잃지 않도록
    /// `required`로 간다. 스냅샷은 [`Self::before_open_snapshot`]에서 이미
    /// `verifying`·`checking`을 걸러 안정 상태만 담으므로 여기서 다시 거르지 않는다.
    fn restore_before_open(&mut self, before_open: Option<BeforeOpen>, challenge_recorded: bool) {
        if challenge_recorded {
            let state = self.stable_state();
            self.set_status(state, None);
            return;
        }
        let Some(before) = before_open else {
            let state = self.stable_state();
            self.set_status(state, None);
            return;
        };
        self.challenge_url = before.challenge_url;
        let error = if before.state == ClearanceState::Failed {
            before.error
        } else {
            None
        };
        self.set_status(before.state, error);
    }

    /// 챌린지를 기록한다.
    ///
    /// 마지막 통과 세션 기록을 지워 같은 쿠키로 닫아도 다시 확인하게 한다.
    /// `replace`가 참이면 받은 URL로 기록을 바꾸고, 거짓이면 아직 기록이 없을
    /// 때만 기록한다. 창이 열려 있거나 닫는 중이면 그 창의 챌린지 기록 표시를
    /// 남긴다. 상태와 revision은 바꾸지 않는다.
    fn record_challenge(&mut self, challenged_url: Url, replace: bool) {
        if replace || self.challenge_url.is_none() {
            self.challenge_url = Some(challenged_url);
        }
        self.last_verified = None;
        if let Some(window) = self.window.as_mut() {
            window.challenge_recorded = true;
        }
        if let Some(closing) = self.closing.as_mut() {
            closing.challenge_recorded = true;
        }
    }

    /// 새 확인을 시작할 준비를 한 곳에서 한다: 확인 번호 발급, 활성 확인 저장,
    /// `checking` 전환, 셸에 시작 지시. 상태가 이미 `checking`이면 revision은
    /// 늘지 않는다.
    fn start_check(
        &mut self,
        session: ClearanceSession,
        cf_clearance_present: bool,
        purpose: CheckPurpose,
        verify_url: Url,
    ) -> Outcome {
        let check_id = self.next_check_id + 1;
        self.next_check_id = check_id;
        self.check = Some(ActiveCheck {
            id: check_id,
            session: session.clone(),
            cf_clearance_present,
            purpose,
        });
        self.set_status(ClearanceState::Checking, None);
        self.outcome(Some(Instruction::StartCheck {
            check_id,
            session,
            verify_url,
        }))
    }

    /// 창이 열려 있는 동안(page-load)의 확인 결과를 반영한다.
    fn finish_page_load_check(
        &mut self,
        active: ActiveCheck,
        result: Result<(), TransportError>,
    ) -> Outcome {
        match result {
            Ok(()) => {
                self.last_verified = Some(active.session);
                self.challenge_url = None;
                let auto_close = match self.window.as_mut() {
                    Some(window) => {
                        window.challenge_recorded = false;
                        window.auto_close
                    }
                    None => false,
                };
                self.set_status(ClearanceState::Ready, None);
                if auto_close {
                    // 챌린지 때문에 연 창은 통과하면 저절로 닫는다. 창을 먼저
                    // 기계에서 없애 이어지는 CloseRequested가 추가 확인 없이
                    // 통과하게 한다.
                    self.window = None;
                    self.outcome(Some(Instruction::CloseWindow))
                } else {
                    // 직접 연 창은 열어 둔 채 ready를 알린다.
                    self.outcome(None)
                }
            }
            Err(TransportError::ChallengeRequired(url)) => {
                // 창이 열려 있는 동안의 확인이 또 챌린지를 받으면 failed가 아니라
                // verifying으로 돌아가 사용자가 계속할 수 있게 한다. 챌린지 URL은
                // 기록한다.
                self.record_challenge(url, false);
                self.set_status(ClearanceState::Verifying, None);
                self.outcome(None)
            }
            Err(error) => {
                self.set_status(
                    ClearanceState::Failed,
                    Some(error.into_engine_error(VERIFICATION_SUBJECT)),
                );
                self.outcome(None)
            }
        }
    }

    /// 창이 없는 상태(닫기 직후)의 최종 확인 결과를 반영한다. 계약 표를 따른다.
    fn finish_final_check(
        &mut self,
        active: ActiveCheck,
        result: Result<(), TransportError>,
    ) -> Outcome {
        match result {
            Ok(()) => {
                self.last_verified = Some(active.session);
                self.challenge_url = None;
                self.set_status(ClearanceState::Ready, None);
            }
            Err(TransportError::ChallengeRequired(url)) => {
                let error = TransportError::ChallengeRequired(url.clone())
                    .into_engine_error(VERIFICATION_SUBJECT);
                self.record_challenge(url, false);
                if active.cf_clearance_present {
                    self.set_status(ClearanceState::Failed, Some(error));
                } else {
                    self.set_status(ClearanceState::Required, None);
                }
            }
            Err(error) => {
                self.set_status(
                    ClearanceState::Failed,
                    Some(error.into_engine_error(VERIFICATION_SUBJECT)),
                );
            }
        }
        self.outcome(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hentaipaw_engine::ErrorCode;
    use std::time::Duration;

    const UA: &str = "Mozilla/5.0 WebView2 Test";

    fn url(raw: &str) -> Url {
        raw.parse().expect("valid test URL")
    }

    fn home() -> Url {
        url("http://127.0.0.1:48777/")
    }

    fn challenged() -> Url {
        url("http://127.0.0.1:48777/articles/42")
    }

    fn new_machine() -> ClearanceMachine {
        ClearanceMachine::new(home())
    }

    fn observed(pairs: &[(&str, &str)]) -> ObservedSession {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        ObservedSession::from_cookies(&pairs, UA).expect("non-empty cookie jar")
    }

    /// `cf_clearance`와 `__cf_bm`이 있는 후보 세션.
    fn with_cf(cf_clearance: &str) -> ObservedSession {
        observed(&[("cf_clearance", cf_clearance), ("__cf_bm", "preauth")])
    }

    /// 인증 전 챌린지 페이지가 만드는 `__cf_bm`만 있는 관찰값.
    fn preauth_cookies() -> ObservedSession {
        observed(&[("__cf_bm", "preauth")])
    }

    fn session_of(observation: &ObservedSession) -> ClearanceSession {
        observation.session.clone()
    }

    /// `begin_open`이 `Create`를 돌려주면 창을 연 것으로 처리하고 계획을 돌려준다.
    fn open_window(machine: &mut ClearanceMachine) -> NewWindow {
        match machine.begin_open() {
            OpenPlan::Create(window) => {
                machine.window_opened(window.clone());
                window
            }
            other => panic!("expected a new window plan, got {other:?}"),
        }
    }

    /// `check_finished`의 지시에서 확인 하나를 꺼낸다.
    fn started_check(outcome: &Outcome) -> (u64, ClearanceSession, Url) {
        match &outcome.instruction {
            Some(Instruction::StartCheck {
                check_id,
                session,
                verify_url,
            }) => (*check_id, session.clone(), verify_url.clone()),
            other => panic!("expected StartCheck, got {other:?}"),
        }
    }

    fn assert_no_instruction(outcome: &Outcome) {
        assert_eq!(outcome.instruction, None, "{outcome:?}");
    }

    fn assert_failed(status: &ClearanceStatus, code: ErrorCode) -> &EngineError {
        assert_eq!(status.state, ClearanceState::Failed, "{status:?}");
        let error = status.error.as_ref().expect("failed carries an error");
        assert_eq!(error.code, code, "{error:?}");
        error
    }

    /// 챌린지를 받고 창을 연 뒤, cf_clearance가 나타나 확인을 시작한다.
    fn auto_window_checking(machine: &mut ClearanceMachine) -> (u64, ObservedSession) {
        machine.challenge_received(challenged());
        open_window(machine);
        let observation = with_cf("v1");
        let outcome = machine.page_load_observed(observation.clone());
        let (check_id, _, _) = started_check(&outcome);
        (check_id, observation)
    }

    // -----------------------------------------------------------------
    // 상태 표현과 revision
    // -----------------------------------------------------------------

    #[test]
    fn initial_status_is_idle_at_revision_zero_and_json_matches_the_contract() {
        assert_eq!(
            ClearanceStatus::initial(),
            ClearanceStatus {
                revision: 0,
                state: ClearanceState::Idle,
                error: None,
            }
        );
        let json = serde_json::to_value(ClearanceStatus::initial()).expect("serializable");
        assert_eq!(json["revision"], 0);
        assert_eq!(json["state"], "idle");
        assert!(json.get("error").is_none(), "{json}");
    }

    #[test]
    fn all_six_states_serialize_lowercase_and_error_is_present_only_when_failed() {
        let cases = [
            (ClearanceState::Idle, "idle"),
            (ClearanceState::Required, "required"),
            (ClearanceState::Verifying, "verifying"),
            (ClearanceState::Checking, "checking"),
            (ClearanceState::Ready, "ready"),
            (ClearanceState::Failed, "failed"),
        ];
        for (state, expected) in cases {
            let status = ClearanceStatus {
                revision: 7,
                state,
                error: (state == ClearanceState::Failed)
                    .then(|| EngineError::new(ErrorCode::AccessDenied, "denied")),
            };
            let json = serde_json::to_value(&status).expect("serializable");
            assert_eq!(json["state"], expected);
            assert_eq!(json["revision"], 7);
            assert_eq!(json.get("error").is_some(), state == ClearanceState::Failed);
        }
    }

    #[test]
    fn revision_moves_only_when_state_or_error_changes() {
        let mut machine = new_machine();
        assert_eq!(machine.status().revision, 0);

        let required = machine.challenge_received(challenged());
        assert_eq!(required.state, ClearanceState::Required);
        assert_eq!(required.revision, 1);

        // 같은 required에서 URL만 바뀌면 revision은 그대로다.
        let same = machine.challenge_received(url("http://127.0.0.1:48777/viewer?articleId=42"));
        assert_eq!(same.state, ClearanceState::Required);
        assert_eq!(same.revision, 1);
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: url("http://127.0.0.1:48777/viewer?articleId=42"),
                auto_close: true,
            })
        });

        let opened = {
            let OpenPlan::Create(window) = machine.begin_open() else {
                panic!("expected Create");
            };
            machine.window_opened(window)
        };
        assert_eq!(opened.state, ClearanceState::Verifying);
        assert_eq!(opened.revision, 2);

        // verifying은 열린 창이 하나뿐이라 다시 열어도 상태가 바뀌지 않는다.
        assert_eq!(machine.begin_open(), OpenPlan::FocusExisting);
        assert_eq!(machine.status().revision, 2);

        let outcome = machine.page_load_observed(with_cf("v1"));
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        assert_eq!(outcome.status.revision, 3);
        let (check_id, ..) = started_check(&outcome);

        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.status.revision, 4);

        // 같은 cf_clearance 재관찰은 아무것도 바꾸지 않는다.
        let same = machine.page_load_observed(with_cf("v1"));
        assert_eq!(same.status.revision, 4);
        assert_no_instruction(&same);
    }

    // -----------------------------------------------------------------
    // 챌린지와 창 열기
    // -----------------------------------------------------------------

    #[test]
    fn challenge_from_idle_records_the_url_and_opens_it_automatically() {
        let mut machine = new_machine();
        let status = machine.challenge_received(challenged());
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 1);

        let OpenPlan::Create(window) = machine.begin_open() else {
            panic!("expected Create");
        };
        assert_eq!(window.url, challenged());
        machine.window_opened(window);
        assert_eq!(machine.status().state, ClearanceState::Verifying);
    }

    #[test]
    fn a_rejected_challenge_records_the_url_and_fails_with_clearance_rejected() {
        let mut machine = new_machine();
        let status = machine.challenge_rejected(challenged());
        assert_eq!(status.state, ClearanceState::Failed);
        assert_eq!(status.revision, 1);
        let error = assert_failed(&status, ErrorCode::ClearanceRejected);
        assert_eq!(error.status, None);
        assert!(
            error.message.contains("Clearance rejected"),
            "{}",
            error.message
        );

        // 사용자가 직접 창을 열면 기록한 챌린지 주소를 쓴다.
        let OpenPlan::Create(window) = machine.begin_open() else {
            panic!("expected Create");
        };
        assert_eq!(window.url, challenged());
        machine.window_opened(window);
        assert_eq!(machine.status().state, ClearanceState::Verifying);
        assert_eq!(machine.status().error, None);
    }

    #[test]
    fn a_rejected_challenge_while_a_check_runs_only_records_the_url() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let observation = with_cf("v1");
        let outcome = machine.page_load_observed(observation.clone());
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        let before = machine.status();

        // 확인 중에는 상태와 revision을 바꾸지 않고 URL만 기록한다.
        let status = machine.challenge_rejected(challenged());
        assert_eq!(status, before);

        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.status.error, None);
    }

    #[test]
    fn opening_without_a_challenge_targets_the_site_home_and_does_not_auto_close() {
        let mut machine = new_machine();
        let window = open_window(&mut machine);
        assert_eq!(window.url, home());
        assert_eq!(machine.status().state, ClearanceState::Verifying);
        // 챌린지 때문에 연 창이 아니면 통과해도 창을 닫지 않는다.
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_no_instruction(&passed);
    }

    #[test]
    fn a_failed_or_ready_state_can_still_open_a_window_and_clears_the_error() {
        // 닫기 최종 확인이 다른 오류로 끝나면 창이 없는 failed가 된다.
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        let (check_id, ..) = started_check(&outcome);
        let failed = machine.check_finished(
            check_id,
            Err(TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(30)),
            }),
        );
        let error = assert_failed(&failed.status, ErrorCode::RateLimited);
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after_seconds, Some(30));
        assert_eq!(failed.status.revision, 4);

        let window = open_window(&mut machine);
        assert_eq!(window.url, challenged());
        let status = machine.status();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 5);

        let outcome = machine.page_load_observed(with_cf("v2"));
        let (check_id, ..) = started_check(&outcome);
        let ready = machine.check_finished(check_id, Ok(()));
        assert_eq!(ready.status.state, ClearanceState::Ready);
        assert_eq!(ready.status.error, None);
        assert_eq!(ready.instruction, Some(Instruction::CloseWindow));

        // ready에서도 다시 창을 열 수 있다. 오류는 없고 상태는 verifying.
        let _ = open_window(&mut machine);
        assert_eq!(machine.status().state, ClearanceState::Verifying);
        assert_eq!(machine.status().error, None);
    }

    #[test]
    fn a_failed_window_open_changes_neither_status_nor_revision() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        let before = machine.status();
        let plan = machine.begin_open();
        assert!(matches!(plan, OpenPlan::Create(_)));
        // 창 생성에 실패하면 window_opened를 부르지 않는다.
        assert_eq!(machine.status(), before);
        assert_eq!(machine.status().revision, 1);
    }

    #[test]
    fn challenge_while_the_window_is_open_in_ready_or_failed_moves_to_verifying() {
        // 직접 연 창이 통과하면 ready이고 창은 열려 있다.
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(
            machine.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        assert_eq!(machine.begin_open(), OpenPlan::FocusExisting);

        let before = machine.status().revision;
        let status = machine.challenge_received(challenged());
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, before + 1);
        // 창은 여전히 열려 있다.
        assert_eq!(machine.begin_open(), OpenPlan::FocusExisting);

        // failed 상태로 만든 뒤에도 같은 규칙이다.
        let mut failed = new_machine();
        open_window(&mut failed);
        let outcome = failed.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let failed_status = failed.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_failed(&failed_status.status, ErrorCode::AccessDenied);
        assert_eq!(failed.status().state, ClearanceState::Failed);
        let before = failed.status().revision;
        let status = failed.challenge_received(challenged());
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, before + 1);
    }

    #[test]
    fn a_challenge_while_the_window_is_open_is_remembered_for_the_next_open() {
        // ready 상태에서 창이 열려 있을 때 새 챌린지가 오면 그 URL을 기억한다.
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(
            machine.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        let status = machine.challenge_received(challenged());
        assert_eq!(status.state, ClearanceState::Verifying);
        let next_open = match machine.window_destroyed() {
            Some(outcome) => {
                assert_eq!(outcome.status.state, ClearanceState::Required);
                outcome.status
            }
            None => panic!("window was open"),
        };
        assert_eq!(next_open.state, ClearanceState::Required);
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });

        // failed 상태에서도 마찬가지다.
        let mut failed = new_machine();
        open_window(&mut failed);
        let outcome = failed.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let _ = failed.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_eq!(failed.status().state, ClearanceState::Failed);
        let another = url("http://127.0.0.1:48777/articles/77");
        assert_eq!(
            failed.challenge_received(another.clone()).state,
            ClearanceState::Verifying
        );
        assert_eq!(
            failed
                .window_destroyed()
                .expect("window was open")
                .status
                .state,
            ClearanceState::Required
        );
        assert_eq!(failed.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: another,
                auto_close: true,
            })
        });
    }

    #[test]
    fn a_first_screen_check_that_passes_after_a_challenge_record_is_ready_without_another_check() {
        let mut machine = new_machine();
        let observation = with_cf("v1");
        open_window(&mut machine);
        let outcome = machine.page_load_observed(observation.clone());
        let (check_id, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, home());
        let before = machine.status();
        assert_eq!(before.state, ClearanceState::Checking);

        // 확인 중 챌린지는 상태·revision을 바꾸지 않고 URL만 기록한다.
        assert_eq!(machine.challenge_received(challenged()), before);

        // 확인이 통과하면 기록한 URL을 이어서 확인하지 않고 ready가 된다.
        let passed = machine.check_finished(check_id, Ok(()));
        assert!(passed.accepted);
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.status.revision, before.revision + 1);
        assert_no_instruction(&passed);

        // 통과하며 기록을 지웠으므로 닫을 때의 확인 주소는 처음 연 홈이다.
        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve { verify_url: home() }
        );
        let closed = machine.finalize_close(Some(observation));
        assert_eq!(closed.status.state, ClearanceState::Ready);
        assert_no_instruction(&closed);

        // 통과한 뒤 새 챌린지를 받으면 창이 없으므로 required로 간다.
        let next_challenge = url("http://127.0.0.1:48777/articles/77");
        let status = machine.challenge_received(next_challenge.clone());
        assert_eq!(status.state, ClearanceState::Required);
        assert!(status.error.is_none());
        assert_eq!(status.revision, closed.status.revision + 1);
        assert_eq!(
            machine.begin_open(),
            OpenPlan::Create(NewWindow {
                url: next_challenge,
                auto_close: true,
            })
        );
    }

    #[test]
    fn a_failed_check_after_a_challenge_record_keeps_it_for_the_next_window() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, home());
        let before = machine.status();

        assert_eq!(machine.challenge_received(challenged()), before);
        // 이미 기록한 URL이 있으면 확인 중 받은 다른 챌린지로 바꾸지 않는다.
        let other = url("http://127.0.0.1:48777/articles/77");
        assert_eq!(machine.challenge_received(other), before);

        let failed = machine.check_finished(check_id, Err(TransportError::AccessDenied));
        assert!(failed.accepted);
        assert_failed(&failed.status, ErrorCode::AccessDenied);
        assert_no_instruction(&failed);

        // 통과하지 못했으므로 기록이 남아 다음 창은 기록한 URL로 열린다.
        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve {
                verify_url: challenged()
            }
        );
        let closed = machine.finalize_close(None);
        assert_eq!(closed.status.state, ClearanceState::Required);
        assert!(closed.status.error.is_none());
        assert_eq!(
            machine.begin_open(),
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        );
    }

    #[test]
    fn a_challenge_while_a_final_check_runs_does_not_start_another_check() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        let (check_id, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, home());
        let before = machine.status();
        assert_eq!(before.state, ClearanceState::Checking);

        assert_eq!(machine.challenge_received(challenged()), before);

        let passed = machine.check_finished(check_id, Ok(()));
        assert!(passed.accepted);
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_no_instruction(&passed);

        // 통과하며 챌린지 기록이 지워졌으므로 다음 수동 창은 홈을 연다.
        assert_eq!(
            machine.begin_open(),
            OpenPlan::Create(NewWindow {
                url: home(),
                auto_close: false,
            })
        );
    }

    // -----------------------------------------------------------------
    // 페이지 로드 관찰과 확인
    // -----------------------------------------------------------------

    #[test]
    fn pre_auth_cookies_alone_never_trigger_a_check_or_failed() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);

        for _ in 0..3 {
            let before = machine.status();
            let outcome = machine.page_load_observed(preauth_cookies());
            assert_no_instruction(&outcome);
            assert_eq!(outcome.status, before);
            assert_eq!(outcome.status.state, ClearanceState::Verifying);
            assert_eq!(outcome.status.error, None);
        }
        // 인증 전 쿠키만으로 닫아도 실패가 아니다(아래 표 테스트에서 required).
        let request = machine.close_requested();
        assert!(matches!(request, CloseRequest::HideAndObserve { .. }));
        let outcome = machine.finalize_close(Some(preauth_cookies()));
        let (check_id, _, _) = started_check(&outcome);
        let result = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(result.status.state, ClearanceState::Required);
        assert_eq!(result.status.error, None);
    }

    #[test]
    fn only_a_new_or_changed_cf_clearance_starts_a_check() {
        let mut machine = new_machine();
        open_window(&mut machine);

        // cf_clearance가 없다가 생기면 확인한다.
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (first_id, first_session, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, home());
        assert_eq!(outcome.status.state, ClearanceState::Checking);

        // 같은 값이면 다른 쿠키나 UA가 달라도 확인하지 않는다.
        let same_value = observed(&[("cf_clearance", "v1"), ("__cf_bm", "changed")]);
        let before = machine.status();
        let skipped = machine.page_load_observed(same_value);
        assert_no_instruction(&skipped);
        assert_eq!(skipped.status, before);

        // 값이 바뀌면 기다리지 않고 바로 새 확인을 시작한다.
        let before_revision = machine.status().revision;
        let outcome = machine.page_load_observed(with_cf("v2"));
        let (second_id, _, _) = started_check(&outcome);
        assert!(second_id > first_id);
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        assert_eq!(outcome.status.revision, before_revision);

        // 이전 확인의 늦은 결과는 번호로 버린다.
        let stale = machine.check_finished(first_id, Ok(()));
        assert_eq!(stale.status.state, ClearanceState::Checking);
        assert_eq!(stale.status.revision, before_revision);
        assert_no_instruction(&stale);
        assert_ne!(first_session, session_of(&with_cf("v2")));

        // 새 확인이 실패하면 이전 확인의 통과는 세션으로 남지 않는다.
        let failed = machine.check_finished(second_id, Err(TransportError::AccessDenied));
        assert_failed(&failed.status, ErrorCode::AccessDenied);
        assert_eq!(failed.status.state, ClearanceState::Failed);
    }

    #[test]
    fn disappearing_cf_clearance_is_only_recorded_and_reappearance_rechecks() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(
            machine.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        assert_eq!(machine.status().revision, 3);

        let without_cf = observed(&[("__cf_bm", "only")]);
        let before = machine.status();
        let outcome = machine.page_load_observed(without_cf);
        assert_no_instruction(&outcome);
        assert_eq!(outcome.status, before);

        // 값이 없어졌다가 다시 생기면 새 관찰로 보고 확인한다.
        let outcome = machine.page_load_observed(with_cf("v2"));
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        let (check_id, ..) = started_check(&outcome);
        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.status.revision, 5);
    }

    #[test]
    fn a_new_window_does_not_recheck_a_session_that_already_passed() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        let (check_id, observation) = auto_window_checking(&mut machine);
        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.instruction, Some(Instruction::CloseWindow));
        assert_eq!(machine.close_requested(), CloseRequest::Allow);

        // 다음에 직접 연 창은 같은 세션이다. 통과한 세션과 같으면 확인하지 않는다.
        open_window(&mut machine);
        let before = machine.status();
        let skipped = machine.page_load_observed(observation.clone());
        assert_no_instruction(&skipped);
        assert_eq!(skipped.status, before);
        assert_eq!(skipped.status.state, ClearanceState::Verifying);

        // 같은 세션으로 닫으면 네트워크 확인 없이 ready이다.
        let request = machine.close_requested();
        assert!(matches!(request, CloseRequest::HideAndObserve { .. }));
        let outcome = machine.finalize_close(Some(observation));
        assert_no_instruction(&outcome);
        assert_eq!(outcome.status.state, ClearanceState::Ready);
    }

    #[test]
    fn page_load_observations_are_ignored_when_no_window_is_open() {
        let mut machine = new_machine();
        let before = machine.status();
        let outcome = machine.page_load_observed(with_cf("v1"));
        assert_no_instruction(&outcome);
        assert_eq!(outcome.status, before);
        assert_eq!(machine.status().revision, 0);
    }

    #[test]
    fn page_load_checks_use_the_verification_url_remembered_at_open() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (_, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, challenged());

        let mut manual = new_machine();
        open_window(&mut manual);
        let outcome = manual.page_load_observed(with_cf("v1"));
        let (_, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, home());
    }

    #[test]
    fn a_challenged_page_load_returns_to_verifying_and_stays_open_until_the_user_closes() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);

        let outcome = machine.page_load_observed(with_cf("v1"));
        let (first_id, ..) = started_check(&outcome);
        let challenged_again = url("http://127.0.0.1:48777/articles/42?again=1");
        let result = machine.check_finished(
            first_id,
            Err(TransportError::ChallengeRequired(challenged_again.clone())),
        );
        assert_eq!(result.status.state, ClearanceState::Verifying);
        assert_eq!(result.status.error, None);
        assert_no_instruction(&result);
        // 창은 여전히 열려 있고, 다음에 또 확인할 수 있다.
        assert_eq!(machine.begin_open(), OpenPlan::FocusExisting);

        let outcome = machine.page_load_observed(with_cf("v2"));
        let (second_id, ..) = started_check(&outcome);
        let passed = machine.check_finished(second_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        // 챌린지 때문에 연 창이었으므로 통과하면 저절로 닫힌다.
        assert_eq!(passed.instruction, Some(Instruction::CloseWindow));

        // 직접 연 창은 챌린지를 받았다가 통과해도 사용자가 닫는다.
        let mut manual = new_machine();
        open_window(&mut manual);
        let outcome = manual.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let result = manual.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(result.status.state, ClearanceState::Verifying);
        let outcome = manual.page_load_observed(with_cf("v2"));
        let (check_id, ..) = started_check(&outcome);
        let passed = manual.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_no_instruction(&passed);
        assert!(matches!(
            manual.close_requested(),
            CloseRequest::HideAndObserve { .. }
        ));
    }

    #[test]
    fn a_page_load_challenge_is_recorded_and_survives_closing_without_cookies() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let _ = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(machine.status().state, ClearanceState::Verifying);

        // 챌린지 기록은 창을 열기 전 스냅샷으로 되돌리지 않는다. 쿠키 없이
        // 닫아도 required로 가고, 다음 창은 기록한 챌린지 URL로 연다.
        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve {
                verify_url: challenged()
            }
        );
        let outcome = machine.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.error, None);
        assert_eq!(outcome.status.revision, 4);
        assert_no_instruction(&outcome);
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    #[test]
    fn a_check_with_cf_clearance_that_is_still_challenged_does_not_fail_the_open_window() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let result = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(result.status.state, ClearanceState::Verifying);
        assert_eq!(result.status.error, None);
        assert_eq!(result.status.revision, 4);
    }

    // -----------------------------------------------------------------
    // 닫기: 즉시 창을 넘기고, 창이 없는 상태에서 확인한다
    // -----------------------------------------------------------------

    #[test]
    fn close_requested_hands_over_the_window_and_cancels_its_running_check() {
        let mut machine = new_machine();
        let before = machine.status();
        assert_eq!(machine.close_requested(), CloseRequest::Allow);
        assert_eq!(machine.status(), before);

        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let before = machine.status();
        assert_eq!(before.state, ClearanceState::Checking);

        let request = machine.close_requested();
        assert_eq!(request, CloseRequest::HideAndObserve { verify_url: home() });
        assert_eq!(machine.status(), before);

        // 취소된 페이지 로드 확인의 늦은 결과는 버려진다.
        let late = machine.check_finished(check_id, Ok(()));
        assert_eq!(late.status, before);
        assert_no_instruction(&late);
    }

    #[test]
    fn closing_with_a_changed_session_runs_one_final_check_without_a_window() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let first = with_cf("v1");
        let outcome = machine.page_load_observed(first.clone());
        let (first_id, ..) = started_check(&outcome);
        assert_eq!(
            machine.check_finished(first_id, Ok(())).status.state,
            ClearanceState::Ready
        );

        let request = machine.close_requested();
        let CloseRequest::HideAndObserve { verify_url } = request else {
            panic!("expected HideAndObserve");
        };
        assert_eq!(verify_url, home());

        let changed = with_cf("v2");
        let outcome = machine.finalize_close(Some(changed.clone()));
        let (final_id, candidate, check_url) = started_check(&outcome);
        assert!(final_id > first_id);
        assert_eq!(candidate, session_of(&changed));
        assert_eq!(check_url, home());
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        assert_eq!(outcome.status.error, None);

        // 창이 사라진 뒤의 Destroyed는 최종 확인을 건드리지 않는다.
        assert!(machine.window_destroyed().is_none());
        assert_eq!(machine.close_requested(), CloseRequest::Allow);

        // 늦은 이전 확인 결과는 무시된다.
        let stale = machine.check_finished(first_id, Ok(()));
        assert_eq!(stale.status.state, ClearanceState::Checking);
        assert_no_instruction(&stale);

        let passed = machine.check_finished(final_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_no_instruction(&passed);
    }

    // 보충 2 닫기 표: 통과 → ready
    #[test]
    fn closing_table_pass_becomes_ready() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        let result = machine.check_finished(check_id, Ok(()));
        assert_eq!(result.status.state, ClearanceState::Ready);
        assert_eq!(result.status.error, None);
        assert_no_instruction(&result);
        // 통과한 세션은 이후 같은 세션의 닫기에서 네트워크 확인 없이 ready다.
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        assert_no_instruction(&outcome);
        assert_eq!(outcome.status.state, ClearanceState::Ready);
    }

    // 보충 2 닫기 표: 챌린지, cf_clearance 있음 → failed(challenge_required)
    #[test]
    fn closing_table_challenge_with_cf_clearance_fails_with_challenge_required() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        let (check_id, ..) = started_check(&outcome);
        let result = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_failed(&result.status, ErrorCode::ChallengeRequired);
        assert_eq!(result.status.error.as_ref().unwrap().status, None);
        assert_eq!(result.status.error.as_ref().unwrap().message,
            "The site requires a Clearance Session for the clearance verification (challenge response).");
        assert_no_instruction(&result);
        // 챌린지 URL은 다음 열기 대상이 된다.
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    // 보충 2 닫기 표: 챌린지, cf_clearance 없음 → required
    #[test]
    fn closing_table_challenge_without_cf_clearance_becomes_required() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(preauth_cookies()));
        let (check_id, ..) = started_check(&outcome);
        let result = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        assert_eq!(result.status.state, ClearanceState::Required);
        assert_eq!(result.status.error, None);

        // 챌린지 URL이 기록되어 다음 창이 그 URL로 열린다.
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    // 보충 2 닫기 표: 그 밖의 오류 → failed
    #[test]
    fn closing_table_other_errors_fail_with_the_mapped_error() {
        let cases = [
            (
                TransportError::AccessDenied,
                ErrorCode::AccessDenied,
                Some(403),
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
                TransportError::NotFound,
                ErrorCode::NotFound,
                Some(404),
                None,
            ),
            (
                TransportError::HttpError { status: 503 },
                ErrorCode::HttpError,
                Some(503),
                None,
            ),
            (
                TransportError::RequestFailed("connection closed".to_string()),
                ErrorCode::NetworkError,
                None,
                None,
            ),
            (
                TransportError::UnexpectedContent("unusable body".to_string()),
                ErrorCode::UnexpectedContent,
                None,
                None,
            ),
            (
                TransportError::ConnectionResetExhausted,
                ErrorCode::ConnectionResetExhausted,
                None,
                None,
            ),
        ];
        for (error, code, status, retry_after) in cases {
            let mut machine = new_machine();
            open_window(&mut machine);
            let _ = machine.close_requested();
            let outcome = machine.finalize_close(Some(with_cf("v1")));
            let (check_id, ..) = started_check(&outcome);
            let result = machine.check_finished(check_id, Err(error));
            let engine = assert_failed(&result.status, code);
            assert_eq!(engine.status, status, "{code:?}");
            assert_eq!(engine.retry_after_seconds, retry_after, "{code:?}");
            assert_no_instruction(&result);
        }
    }

    // 보충 2 닫기 표: 확인할 쿠키가 없음 → 창을 열기 전 상태
    #[test]
    fn closing_without_cookies_restores_idle_and_required_before_open_states() {
        // idle → 열기 → 쿠키 없음 → idle
        let mut idle = new_machine();
        open_window(&mut idle);
        assert_eq!(idle.status().revision, 1);
        let _ = idle.close_requested();
        let outcome = idle.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Idle);
        assert_eq!(outcome.status.error, None);
        assert_eq!(outcome.status.revision, 2);
        assert_no_instruction(&outcome);
        assert!(idle.window_destroyed().is_none());
        assert_eq!(idle.status().revision, 2);

        // required(챌린지 URL 있음) → 열기 → 쿠키 없음 → required, URL 유지
        let mut required = new_machine();
        required.challenge_received(challenged());
        open_window(&mut required);
        assert_eq!(required.status().revision, 2);
        let _ = required.close_requested();
        let outcome = required.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.error, None);
        assert_eq!(outcome.status.revision, 3);
        assert_no_instruction(&outcome);
        assert_eq!(required.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    #[test]
    fn closing_without_cookies_restores_ready_and_failed_before_open_states() {
        // ready → 직접 연 창 → 쿠키 없이 닫기 → ready
        let mut ready = new_machine();
        ready.challenge_received(challenged());
        let (check_id, observation) = auto_window_checking(&mut ready);
        assert_eq!(
            ready.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        open_window(&mut ready);
        assert_eq!(ready.status().state, ClearanceState::Verifying);
        let before = ready.status().revision;
        let _ = ready.close_requested();
        let outcome = ready.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        assert_eq!(outcome.status.error, None);
        assert_eq!(outcome.status.revision, before + 1);
        assert_no_instruction(&outcome);
        // 통과한 세션은 그대로 남아 같은 세션으로 다시 열면 확인하지 않는다.
        open_window(&mut ready);
        let skipped = ready.page_load_observed(observation);
        assert_no_instruction(&skipped);
        assert_eq!(skipped.status.state, ClearanceState::Verifying);

        // failed → 직접 연 창 → 쿠키 없이 닫기 → failed(같은 오류 유지)
        let mut failed = new_machine();
        let _ = auto_window_checking(&mut failed);
        let _ = failed.close_requested();
        let outcome = failed.finalize_close(Some(with_cf("v1")));
        let (check_id, ..) = started_check(&outcome);
        let original = failed.check_finished(check_id, Err(TransportError::AccessDenied));
        let original_error = assert_failed(&original.status, ErrorCode::AccessDenied).clone();
        assert_eq!(failed.status().state, ClearanceState::Failed);

        open_window(&mut failed);
        assert_eq!(failed.status().state, ClearanceState::Verifying);
        assert_eq!(failed.status().error, None);
        let _ = failed.close_requested();
        let outcome = failed.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Failed);
        assert_eq!(outcome.status.error, Some(original_error));
        assert_eq!(outcome.status.revision, original.status.revision + 2);
    }

    #[test]
    fn closing_while_a_page_load_check_is_running_and_no_cookies_restores_before_open() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(machine.status().state, ClearanceState::Checking);

        let _ = machine.close_requested();
        let outcome = machine.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Idle);
        assert_eq!(outcome.status.revision, 3);
        assert_no_instruction(&outcome);

        let late = machine.check_finished(check_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Idle);
        assert_eq!(late.status.revision, 3);
        assert_no_instruction(&late);
    }

    #[test]
    fn closing_with_the_same_verified_session_becomes_ready_without_another_check() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let observation = with_cf("v1");
        let outcome = machine.page_load_observed(observation.clone());
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(
            machine.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        assert_eq!(machine.status().revision, 3);

        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(observation));
        assert_no_instruction(&outcome);
        assert_eq!(outcome.status.state, ClearanceState::Ready);
        // ready가 유지되므로 revision은 늘지 않는다.
        assert_eq!(outcome.status.revision, 3);
    }

    // -----------------------------------------------------------------
    // 예상 밖 파괴와 늦은 결과
    // -----------------------------------------------------------------

    #[test]
    fn window_destroyed_cleans_up_verifying_and_checking_to_required_or_idle() {
        // verifying, 챌린지 URL 없음 → idle
        let mut manual = new_machine();
        open_window(&mut manual);
        let outcome = manual.window_destroyed().expect("window was open");
        assert_eq!(outcome.status.state, ClearanceState::Idle);
        assert_eq!(outcome.status.revision, 2);
        assert_eq!(manual.close_requested(), CloseRequest::Allow);

        // verifying, 챌린지 URL 있음 → required
        let mut challenged_machine = new_machine();
        challenged_machine.challenge_received(challenged());
        open_window(&mut challenged_machine);
        let outcome = challenged_machine
            .window_destroyed()
            .expect("window was open");
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.error, None);

        // checking → 확인 취소, required/idle로, 늦은 결과 무시
        let mut checking = new_machine();
        let (check_id, _) = auto_window_checking(&mut checking);
        let outcome = checking.window_destroyed().expect("window was open");
        assert_eq!(outcome.status.state, ClearanceState::Required);
        let late = checking.check_finished(check_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Required);
        assert_no_instruction(&late);

        let mut manual_checking = new_machine();
        open_window(&mut manual_checking);
        let outcome = manual_checking.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let outcome = manual_checking.window_destroyed().expect("window was open");
        assert_eq!(outcome.status.state, ClearanceState::Idle);
        let late = manual_checking.check_finished(check_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Idle);
        assert_eq!(late.status.revision, 3);
    }

    #[test]
    fn window_destroyed_keeps_ready_and_failed_and_does_not_cancel_a_final_check() {
        let mut ready = new_machine();
        open_window(&mut ready);
        let outcome = ready.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        assert_eq!(
            ready.check_finished(check_id, Ok(())).status.state,
            ClearanceState::Ready
        );
        let before = ready.status();
        let outcome = ready.window_destroyed().expect("window was open");
        assert_eq!(outcome.status, before);
        assert_no_instruction(&outcome);
        assert_eq!(ready.close_requested(), CloseRequest::Allow);

        let mut failed = new_machine();
        open_window(&mut failed);
        let outcome = failed.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let failed_before = failed
            .check_finished(check_id, Err(TransportError::AccessDenied))
            .status;
        let outcome = failed.window_destroyed().expect("window was open");
        assert_eq!(outcome.status, failed_before);

        // 닫기 뒤 창이 없을 때의 Destroyed는 최종 확인을 취소하지 않는다.
        let mut closing = new_machine();
        open_window(&mut closing);
        let _ = closing.close_requested();
        let outcome = closing.finalize_close(Some(with_cf("v1")));
        let (final_id, ..) = started_check(&outcome);
        assert_eq!(closing.status().state, ClearanceState::Checking);
        assert!(closing.window_destroyed().is_none());
        let result = closing.check_finished(final_id, Ok(()));
        assert_eq!(result.status.state, ClearanceState::Ready);
    }

    #[test]
    fn opening_during_a_final_check_cancels_it_and_becomes_verifying() {
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf("v1")));
        let (final_id, ..) = started_check(&outcome);
        assert_eq!(machine.status().state, ClearanceState::Checking);

        // 창이 없는 checking 상태에서 새 창을 연다.
        let window = open_window(&mut machine);
        assert_eq!(window.url, challenged());
        let status = machine.status();
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.error, None);
        assert_eq!(status.revision, 4);

        // 취소된 최종 확인의 늦은 결과는 무시된다.
        let late = machine.check_finished(final_id, Ok(()));
        assert_eq!(late.status.state, ClearanceState::Verifying);
        assert_eq!(late.status.revision, 4);
        assert_no_instruction(&late);

        // 새 창에서 새 확인을 시작할 수 있다.
        let outcome = machine.page_load_observed(with_cf("v2"));
        let (next_id, ..) = started_check(&outcome);
        assert!(next_id > final_id);
        assert_eq!(outcome.status.state, ClearanceState::Checking);
    }

    #[test]
    fn check_finished_ignores_unknown_and_duplicate_check_ids() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let before = machine.status();

        let unknown = machine.check_finished(check_id + 99, Ok(()));
        assert_eq!(unknown.status, before);
        assert_no_instruction(&unknown);

        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        let after = machine.status();

        // 같은 번호로 다시 끝내도 아무 일도 없다.
        let duplicate = machine.check_finished(check_id, Err(TransportError::AccessDenied));
        assert_eq!(duplicate.status, after);
        assert_no_instruction(&duplicate);
        assert_eq!(after.state, ClearanceState::Ready);
    }

    #[test]
    fn transport_errors_map_to_contract_codes_without_leaking_cookie_material() {
        let secret = "SECRET_COOKIE_VALUE_123";
        let mut machine = new_machine();
        open_window(&mut machine);
        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(with_cf(secret)));
        let (check_id, session, _) = started_check(&outcome);
        assert_eq!(session.user_agent(), UA);
        assert!(format!("{session:?}").contains("redacted"));
        assert!(!format!("{session:?}").contains(secret));

        let result = machine.check_finished(
            check_id,
            Err(TransportError::ChallengeRequired(challenged())),
        );
        let error = assert_failed(&result.status, ErrorCode::ChallengeRequired);
        assert!(!error.message.contains(secret));
        assert!(!error.message.contains("cf_clearance"));
        let json = serde_json::to_string(&result.status).expect("serializable");
        assert!(!json.contains(secret), "{json}");
        assert!(!json.contains("cf_clearance"), "{json}");
        assert_eq!(result.status.error.as_ref().unwrap().message,
            "The site requires a Clearance Session for the clearance verification (challenge response).");
    }

    #[test]
    fn observed_session_from_cookies_extracts_cf_clearance_and_rejects_empty_jar() {
        assert!(ObservedSession::from_cookies(&[], UA).is_none());

        let only_preauth = preauth_cookies();
        assert!(only_preauth.cf_clearance.is_none());
        let with_clearance = with_cf("token");
        assert_eq!(with_clearance.cf_clearance.as_deref(), Some("token"));

        // Debug는 쿠키 이름과 값을 드러내지 않는다.
        let debug = format!("{with_clearance:?}");
        assert!(!debug.contains("cf_clearance"), "{debug}");
        assert!(!debug.contains("token"), "{debug}");
        assert!(!debug.contains("__cf_bm"), "{debug}");
    }

    // -----------------------------------------------------------------
    // 보충 3 챌린지 기록: 통과 기록 지우기, verifying/checking 기록,
    // 직접 연 창의 확인 URL
    // -----------------------------------------------------------------

    #[test]
    fn a_new_site_challenge_clears_the_verified_session_and_rechecks_same_cookies() {
        // (가) 세션 A 통과 → 새 챌린지 → 창 열기 → 같은 쿠키로 닫기 → 새 확인.
        let mut machine = new_machine();
        machine.challenge_received(challenged());
        let (check_id, observation) = auto_window_checking(&mut machine);
        let passed = machine.check_finished(check_id, Ok(()));
        assert_eq!(passed.status.state, ClearanceState::Ready);
        assert_eq!(passed.instruction, Some(Instruction::CloseWindow));
        assert_eq!(machine.close_requested(), CloseRequest::Allow);

        let new_challenge = url("http://127.0.0.1:48777/articles/77");
        let status = machine.challenge_received(new_challenge.clone());
        assert_eq!(status.state, ClearanceState::Required);

        let window = open_window(&mut machine);
        assert_eq!(window.url, new_challenge);
        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve {
                verify_url: new_challenge.clone()
            }
        );
        // 이전 통과 세션과 같은 쿠키여도 새 확인을 시작한다.
        let outcome = machine.finalize_close(Some(observation));
        let (next_id, _, verify_url) = started_check(&outcome);
        assert!(next_id > check_id);
        assert_eq!(verify_url, new_challenge);
        assert_eq!(outcome.status.state, ClearanceState::Checking);
    }

    #[test]
    fn a_new_site_challenge_while_a_manual_window_is_ready_clears_the_verified_session() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let observation = with_cf("v1");
        let outcome = machine.page_load_observed(observation.clone());
        let (check_id, ..) = started_check(&outcome);
        let ready = machine.check_finished(check_id, Ok(()));
        assert_eq!(ready.status.state, ClearanceState::Ready);
        assert_no_instruction(&ready);

        let before = ready.status.revision;
        let status = machine.challenge_received(challenged());
        assert_eq!(status.state, ClearanceState::Verifying);
        assert_eq!(status.revision, before + 1);

        let _ = machine.close_requested();
        let outcome = machine.finalize_close(Some(observation));
        let (final_id, _, verify_url) = started_check(&outcome);
        assert!(final_id > check_id);
        assert_eq!(verify_url, challenged());
        assert_eq!(outcome.status.state, ClearanceState::Checking);
    }

    #[test]
    fn a_challenge_while_verifying_is_recorded_and_closing_without_cookies_requires_it() {
        // (나) 직접 연 창이 verifying일 때 챌린지 → 상태·revision 그대로 →
        // 쿠키 없이 닫기 → required, 다음 창은 챌린지 URL.
        let mut machine = new_machine();
        open_window(&mut machine);
        let before = machine.status();
        assert_eq!(before.state, ClearanceState::Verifying);

        let observed = machine.challenge_received(challenged());
        assert_eq!(observed, before, "상태와 revision은 바뀌지 않는다");

        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve {
                verify_url: challenged()
            }
        );
        let outcome = machine.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.error, None);
        assert_eq!(outcome.status.revision, before.revision + 1);
        assert_no_instruction(&outcome);

        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    #[test]
    fn a_manual_window_checks_the_recorded_challenge_url_once_cookies_appear() {
        // (다) 직접 연 창이 챌린지를 기록한 뒤 쿠키가 생기면 그 URL로 확인한다.
        let mut machine = new_machine();
        open_window(&mut machine);
        let before = machine.status();
        assert_eq!(machine.challenge_received(challenged()), before);

        let outcome = machine.page_load_observed(with_cf("v1"));
        let (_, _, verify_url) = started_check(&outcome);
        assert_eq!(verify_url, challenged());
        assert_eq!(outcome.status.state, ClearanceState::Checking);
    }

    #[test]
    fn a_challenge_while_checking_is_recorded_and_changes_nothing_else() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let before = machine.status();
        assert_eq!(before.state, ClearanceState::Checking);

        let same = machine.challenge_received(challenged());
        assert_eq!(same, before, "checking의 상태와 revision은 그대로다");

        // 다음 확인은 기록한 챌린지 URL로 하고, revision은 checking 그대로다.
        let outcome = machine.page_load_observed(with_cf("v2"));
        let (next_id, _, verify_url) = started_check(&outcome);
        assert!(next_id > check_id);
        assert_eq!(verify_url, challenged());
        assert_eq!(outcome.status.state, ClearanceState::Checking);
        assert_eq!(outcome.status.revision, before.revision);

        // 쿠키 없이 닫으면 required로 가고 챌린지 URL은 남는다.
        assert_eq!(
            machine.close_requested(),
            CloseRequest::HideAndObserve {
                verify_url: challenged()
            }
        );
        let outcome = machine.finalize_close(None);
        assert_eq!(outcome.status.state, ClearanceState::Required);
        assert_eq!(outcome.status.revision, before.revision + 1);
        assert_eq!(machine.begin_open(), {
            OpenPlan::Create(NewWindow {
                url: challenged(),
                auto_close: true,
            })
        });
    }

    #[test]
    fn check_finished_reports_only_the_check_that_is_still_active_as_accepted() {
        let mut machine = new_machine();
        open_window(&mut machine);
        let outcome = machine.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let accepted = machine.check_finished(check_id, Ok(()));
        assert!(accepted.accepted);
        let duplicate = machine.check_finished(check_id, Ok(()));
        assert!(!duplicate.accepted, "이미 끝난 확인은 받아들이지 않는다");

        // 닫기로 취소된 확인은 받아들이지 않는다.
        let mut cancelled = new_machine();
        open_window(&mut cancelled);
        let outcome = cancelled.page_load_observed(with_cf("v1"));
        let (check_id, ..) = started_check(&outcome);
        let _ = cancelled.close_requested();
        let late = cancelled.check_finished(check_id, Ok(()));
        assert!(!late.accepted, "취소된 확인은 받아들이지 않는다");

        // 새 확인으로 대체된 이전 확인도 받아들이지 않는다.
        let mut replaced = new_machine();
        open_window(&mut replaced);
        let outcome = replaced.page_load_observed(with_cf("v1"));
        let (first_id, ..) = started_check(&outcome);
        let _ = replaced.page_load_observed(with_cf("v2"));
        let stale = replaced.check_finished(first_id, Ok(()));
        assert!(!stale.accepted, "대체된 확인은 받아들이지 않는다");
    }
}
