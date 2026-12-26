//! 인증 창과 **Clearance Session** 확인을 조율하는 셸 어댑터.
//!
//! 순수 상태 전이와 지시는 [`crate::clearance_state`]에 있다. 이 모듈은 그 지시를
//! Tauri/WebView2에서 실행하고 결과를 다시 상태 기계에 넘긴다.
//!
//! 스레드 규칙:
//! - 창 이벤트 콜백은 메인(UI) 스레드에서 돈다. 여기서는 오래 걸리는 일을 하지 않고
//!   비동기 작업을 띄우기만 한다.
//! - `cookies_for_url`은 Windows WebView2에서 UI 스레드에서 부르면 교착하므로
//!   블로킹 풀(`spawn_blocking`)에서 읽는다.
//! - `with_webview`는 메인 스레드로 디스패치되므로 User-Agent 설정값도 oneshot
//!   채널로 async 작업이 받아 온다.
//! - 확인 작업은 하나만 산다. 새 확인·새 창·닫기·예상 밖 파괴가 이전 작업을
//!   abort하고, 늦게 도착한 결과는 상태 기계가 확인 번호로 버린다.
//! - 쿠키 이름·값과 세션은 로그·오류·상태 어디에도 내보내지 않는다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    ClearanceOutcome, ClearanceProvider, ClearanceSession, EngineError, ErrorCode,
    ReqwestSiteTransport, SiteOrigin, Url,
};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, CloseRequestApi, Emitter, EventTarget, Manager, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

use crate::clearance_state::{
    ClearanceMachine, ClearanceStatus, CloseRequest, Instruction, ObservedSession, OpenPlan,
};
use crate::window::{
    clearance_window_placement, CLEARANCE_WINDOW_HEIGHT, CLEARANCE_WINDOW_LABEL,
    CLEARANCE_WINDOW_MIN_HEIGHT, CLEARANCE_WINDOW_MIN_WIDTH, CLEARANCE_WINDOW_TITLE,
    CLEARANCE_WINDOW_WIDTH, MAIN_WINDOW_LABEL,
};

/// 메인 창에만 보내는 Clearance 상태 변경 이벤트 이름.
pub const CLEARANCE_CHANGED_EVENT: &str = "clearance-changed";

/// 챌린지 풀이를 위해 인증 창에서만 추가로 허용하는 출처.
const CHALLENGE_ORIGIN_SCHEME: &str = "https";
const CHALLENGE_ORIGIN_HOST: &str = "challenges.cloudflare.com";

/// WebView2 설정(User-Agent) 조회를 기다리는 최대 시간.
const WEBVIEW_SETUP_TIMEOUT: Duration = Duration::from_secs(5);

/// 닫힌 창이 실제로 사라지기를 기다리는 최대 시간과 확인 간격.
const WINDOW_GONE_TIMEOUT: Duration = Duration::from_secs(3);
const WINDOW_GONE_POLL: Duration = Duration::from_millis(5);

/// 진행 중인 닫기 처리(쿠키 읽기·창 제거·최종 확인 시작)가 끝나기를 기다리는 최대 시간.
const CLOSE_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

/// 인증 창의 이동 허용 목록.
///
/// 설정된 사이트 출처(스킴·호스트·포트가 모두 같아야 함)와
/// `https://challenges.cloudflare.com`만 허용한다. 그 밖의 주소, 하위 도메인,
/// 다른 포트, http로 내려간 챌린지 주소는 모두 막는다.
pub fn is_allowed_clearance_navigation(candidate: &Url, site_origin: &SiteOrigin) -> bool {
    if site_origin.matches(candidate) {
        return true;
    }
    candidate.scheme() == CHALLENGE_ORIGIN_SCHEME
        && candidate.host_str() == Some(CHALLENGE_ORIGIN_HOST)
        && candidate.port_or_known_default() == Some(443)
}

/// 셸이 공유하는 상태 기계와 실행 중인 작업 핸들.
struct Runtime {
    machine: ClearanceMachine,
    /// 진행 중인(또는 마지막으로 시작한) 확인 작업. 새 확인을 시작하거나 창·닫기
    /// 사건이 확인을 취소할 때 abort한다.
    check_task: Option<tauri::async_runtime::JoinHandle<()>>,
    /// 지금 열려 있는 네이티브 인증 창. 자동 닫힘 때 정확히 이 창만 없앤다.
    open_window: Option<WebviewWindow>,
    /// CloseRequested를 받아 쿠키를 읽고 창을 없애는 중인지. 이 동안 새 창 열기는
    /// 이 과정이 끝나기를 기다린다.
    closing: bool,
}

impl Runtime {
    fn cancel_check(&mut self) {
        if let Some(task) = self.check_task.take() {
            task.abort();
        }
    }
}

/// 인증 창·확인 상태를 소유하는 조정자.
///
/// 엔진의 [`ClearanceProvider`]로 주입되고, `get_clearance_status`와
/// `open_clearance_window` 명령도 이 객체를 공유한다.
pub struct ClearanceCoordinator {
    /// `setup`에서 한 번 붙인다. 테스트에서는 비어 있을 수 있다.
    app: OnceLock<AppHandle>,
    runtime: Mutex<Runtime>,
    site_origin: SiteOrigin,
    /// 인증 창 전용 WebView2 user-data 디렉터리(`<data root>\clearance`).
    data_dir: PathBuf,
    /// 다운로드용 연결을 확인하는 데 쓰는 전송. 엔진과 같은 객체다.
    transport: Arc<ReqwestSiteTransport>,
    /// 창 생성·열기와 페이지 로드 관찰을 한 번에 하나만 실행한다(더블클릭에도 창 하나).
    window_gate: tokio::sync::Mutex<()>,
    /// 닫기 처리(창 제거·최종 상태 반영)가 끝났음을 기다리는 열기 요청에 알린다.
    close_done: tokio::sync::Notify,
}

impl ClearanceCoordinator {
    /// 사이트 홈·출처·데이터 폴더·공유 전송으로 조정자를 만든다.
    /// 초기 상태는 revision 0의 `idle`이다.
    pub fn new(
        site_home: Url,
        site_origin: SiteOrigin,
        data_dir: PathBuf,
        transport: Arc<ReqwestSiteTransport>,
    ) -> Self {
        Self {
            app: OnceLock::new(),
            runtime: Mutex::new(Runtime {
                machine: ClearanceMachine::new(site_home),
                check_task: None,
                open_window: None,
                closing: false,
            }),
            site_origin,
            data_dir,
            transport,
            window_gate: tokio::sync::Mutex::new(()),
            close_done: tokio::sync::Notify::new(),
        }
    }

    /// 실행 중인 앱 핸들을 붙인다. `setup`에서 한 번 호출한다.
    pub fn attach_app(&self, app: AppHandle) {
        if self.app.set(app).is_err() {
            eprintln!("Clearance: the app handle was attached more than once");
        }
    }

    /// 현재 화면용 상태 복제본. 이벤트 없이 명령 응답으로 쓴다.
    pub fn status(&self) -> ClearanceStatus {
        self.lock_runtime().machine.status()
    }

    fn lock_runtime(&self) -> MutexGuard<'_, Runtime> {
        self.runtime.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 바뀐 상태를 메인 창에만 보낸다.
    ///
    /// 상태가 바뀐 전이에서만 부른다. 두 발행이 뒤바뀌어 도착해도 화면은 revision이
    /// 큰 상태만 반영한다. 발행은 상태 잠금 밖에서 한다: `emit_to`는 JS 리스너가
    /// 있으면 메인 스레드 실행을 기다릴 수 있어, 잠금을 쥔 채 부르면 메인 스레드의
    /// 창 이벤트 처리와 서로를 기다리는 교착이 날 수 있다.
    fn publish(&self, status: &ClearanceStatus) {
        let Some(app) = self.app.get() else {
            return;
        };
        if let Err(error) = app.emit_to(
            EventTarget::labeled(MAIN_WINDOW_LABEL),
            CLEARANCE_CHANGED_EVENT,
            status,
        ) {
            eprintln!("Failed to emit clearance-changed: {error}");
        }
    }

    /// 인증 창을 연다. 이미 열려 있으면 위치·크기를 유지한 채 앞으로 가져온다.
    ///
    /// 데이터 폴더를 만들지 못하면 `io_error`(경로 포함), 창을 만들지 못하면
    /// `clearance_unavailable`, 그 밖의 내부 실패는 `internal_error`로 거부한다.
    /// 거부할 때는 상태와 revision을 바꾸지 않는다. `verifying` 전환은 창 생성이
    /// 성공한 뒤에만 일어나며, 진행 중이던 확인은 그때 취소된다.
    pub async fn open_window(self: &Arc<Self>) -> Result<(), EngineError> {
        // 동시에 눌러도 창은 하나만 만든다.
        let _gate = self.window_gate.lock().await;
        let Some(app) = self.app.get().cloned() else {
            return Err(internal_error(
                "The clearance coordinator is not attached to the running application.",
            ));
        };

        // 이미 열려 있으면 앞으로 가져온다. 상태와 네이티브 창이 어긋났으면(파괴
        // 이벤트가 아직 처리되지 않은 경우) 정리하고 다시 계획한다. 기계에는 창이
        // 없는데 네이티브 창이 남아 있으면(닫기·자동 닫힘 처리 중) 창이 사라지고
        // 닫기 처리가 끝날 때까지 기다린 뒤 다시 계획한다.
        let plan = loop {
            // 닫기 처리(쿠키 읽기·창 제거·최종 상태 반영)가 끝나기를 기다린다.
            // 이 사이 상태가 바뀌었을 수 있으므로 계획도 매번 다시 세운다. 이
            // 재확인이 없으면 늦은 finalize_close가 새 창의 상태를 덮어쓴다.
            self.wait_for_close_sequence().await?;
            let existing = app.get_webview_window(CLEARANCE_WINDOW_LABEL);
            let plan = {
                let mut runtime = self.lock_runtime();
                match runtime.machine.begin_open() {
                    OpenPlan::FocusExisting if existing.is_some() => {
                        let existing = existing.expect("checked above");
                        drop(runtime);
                        return focus_clearance_window(&existing);
                    }
                    OpenPlan::FocusExisting => {
                        let before = runtime.machine.status().revision;
                        let outcome = runtime.machine.window_destroyed();
                        runtime.cancel_check();
                        runtime.open_window = None;
                        let status = outcome.map(|outcome| outcome.status);
                        drop(runtime);
                        if let Some(status) = status {
                            if status.revision != before {
                                self.publish(&status);
                            }
                        }
                        continue;
                    }
                    plan @ OpenPlan::Create(_) => plan,
                }
            };
            if existing.is_none() {
                // 계획을 세우는 사이에 닫기가 시작됐다면 그 결과를 반영한 뒤 다시
                // 계획한다. 창이 없으면 그 사이 새 닫기 요청은 시작될 수 없다.
                if self.lock_runtime().closing {
                    continue;
                }
                break plan;
            }
            if !wait_until_window_gone(&app).await {
                return Err(internal_error(
                    "The previous clearance window did not close in time.",
                ));
            }
            // 창이 사라진 직후에는 아직 finalize_close 전일 수 있다. 루프 처음으로
            // 돌아가 closing이 풀릴 때까지 기다린다.
        };
        let OpenPlan::Create(new_window) = plan else {
            return Err(internal_error("The clearance window could not be planned."));
        };

        // 데이터 폴더는 필요할 때(인증 창을 열 때) 만든다. 실패하면 상태는 그대로
        // 두고 io_error와 경로를 돌려준다.
        if let Err(reason) = ensure_data_dir(&self.data_dir).await {
            return Err(data_dir_error(&self.data_dir, &reason));
        }

        let window = match self.build_window(&app, &new_window.url) {
            Ok(window) => window,
            Err(error) => return Err(window_build_error(&error)),
        };

        // 창이 실제로 만들어진 뒤에만 verifying으로 전이하고 진행 중이던 확인을
        // 취소한다. 이전 확인의 늦은 결과는 확인 번호로 버려진다.
        let (status, changed) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let status = runtime.machine.window_opened(new_window);
            runtime.cancel_check();
            runtime.open_window = Some(window.clone());
            (status.clone(), status.revision != before)
        };
        if changed {
            self.publish(&status);
        }

        // 메인 창이 놓인 모니터 작업 영역 안, 메인 창 중앙에 둔다. 모니터 정보를
        // 얻지 못하면 빌더의 `.center()`가 그대로 남는다.
        if let Some(main) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if let Some(position) = clearance_window_placement(&main) {
                if let Err(error) = window.set_position(position) {
                    eprintln!("Clearance: could not position the clearance window: {error}");
                }
            }
        }
        if let Err(error) = window.show() {
            eprintln!("Clearance: could not show the clearance window: {error}");
        }
        if let Err(error) = window.set_focus() {
            eprintln!("Clearance: could not focus the clearance window: {error}");
        }

        Ok(())
    }

    /// 닫기 처리가 끝날 때까지 기다린다. 닫기와 무관하면 바로 돌아온다.
    async fn wait_for_close_sequence(&self) -> Result<(), EngineError> {
        loop {
            let notified = self.close_done.notified();
            if !self.lock_runtime().closing {
                return Ok(());
            }
            if tokio::time::timeout(CLOSE_WAIT_TIMEOUT, notified)
                .await
                .is_err()
            {
                return Err(internal_error("The clearance window is still closing."));
            }
        }
    }

    /// 인증 창 빌더를 만들고 숨긴 창을 만든다. 보여 주는 일은 상태를 바꾼 뒤
    /// `open_window`가 맡는다.
    ///
    /// 페이지에 앱 스크립트나 안내를 주입하지 않는다(초기화 스크립트·eval 없음).
    /// 이동 허용 목록, 새 창 차단, 다운로드 차단, 페이지 로드 콜백만 등록한다.
    fn build_window(self: &Arc<Self>, app: &AppHandle, url: &Url) -> Result<WebviewWindow, String> {
        let site_origin = self.site_origin.clone();
        let page_load_coordinator = Arc::clone(self);
        let builder = WebviewWindowBuilder::new(
            app,
            CLEARANCE_WINDOW_LABEL,
            WebviewUrl::External(url.clone()),
        )
        .title(CLEARANCE_WINDOW_TITLE)
        .inner_size(CLEARANCE_WINDOW_WIDTH, CLEARANCE_WINDOW_HEIGHT)
        .min_inner_size(CLEARANCE_WINDOW_MIN_WIDTH, CLEARANCE_WINDOW_MIN_HEIGHT)
        // 네이티브 타이틀 바, 크기 조절 가능, 항상 위 아님, 모달/소유 창 아님.
        .resizable(true)
        .decorations(true)
        .always_on_top(false)
        // 위치와 상태를 정하기 전에 보이면 깜빡인다.
        .visible(false)
        // 모니터 정보를 얻지 못했을 때의 Tauri 기본 배치.
        .center()
        .data_directory(self.data_dir.clone())
        .on_navigation(move |candidate| is_allowed_clearance_navigation(candidate, &site_origin))
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .on_download(|_webview, _event| false)
        .on_page_load(move |window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let coordinator = Arc::clone(&page_load_coordinator);
                // 콜백은 메인 스레드에서 돈다. 쿠키·UA 읽기와 상태 처리는 비동기
                // 작업으로 넘겨 콜백을 즉시 돌려보낸다.
                tauri::async_runtime::spawn(async move {
                    coordinator.handle_page_loaded(window).await;
                });
            }
        });
        let window = builder.build().map_err(|error| error.to_string())?;

        // 닫기 요청과 파괴를 받는다. 콜백은 메인 스레드에서 돌므로 오래 걸리는
        // 일은 하지 않는다.
        let event_coordinator = Arc::clone(self);
        let event_window = window.clone();
        window
            .on_window_event(move |event| event_coordinator.on_window_event(&event_window, event));
        Ok(window)
    }

    /// 창 이벤트 콜백. 메인 스레드에서 불리므로 여기서 기다리지 않는다.
    fn on_window_event(self: &Arc<Self>, window: &WebviewWindow, event: &WindowEvent) {
        match event {
            WindowEvent::CloseRequested { api, .. } => self.on_close_requested(window, api),
            WindowEvent::Destroyed => self.on_destroyed(),
            _ => {}
        }
    }

    /// 사용자가 창을 닫으려 할 때. 창을 즉시 숨기고, 쿠키·User-Agent를 읽은 뒤
    /// 창을 없애고, 확인은 창이 없는 상태에서 시작한다.
    fn on_close_requested(self: &Arc<Self>, window: &WebviewWindow, api: &CloseRequestApi) {
        let request = {
            let mut runtime = self.lock_runtime();
            let request = runtime.machine.close_requested();
            if matches!(request, CloseRequest::HideAndObserve { .. }) {
                runtime.closing = true;
                runtime.cancel_check();
                runtime.open_window = None;
            }
            request
        };
        match request {
            CloseRequest::Allow => {
                // 추가 확인 없이 닫힌다.
            }
            CloseRequest::HideAndObserve { verify_url } => {
                api.prevent_close();
                // X를 누른 즉시 창을 숨긴다. 쿠키를 읽는 동안에도 창이 보이지
                // 않아야 하고, 확인이 오래 걸려도 창은 남지 않는다.
                if let Err(error) = window.hide() {
                    eprintln!("Clearance: could not hide the clearance window: {error}");
                }
                let coordinator = Arc::clone(self);
                let window = window.clone();
                tauri::async_runtime::spawn(async move {
                    coordinator.finish_close(window, verify_url).await;
                });
            }
        }
    }

    /// 숨긴 창에서 쿠키·User-Agent를 읽고 창을 없앤 뒤 최종 결과를 반영한다.
    async fn finish_close(self: Arc<Self>, window: WebviewWindow, verify_url: Url) {
        let observation = self.read_observation(&window, verify_url).await;
        let app = window.app_handle().clone();
        // 쿠키·UA를 읽은 뒤 창을 없앤다. 확인은 창이 없는 상태에서 시작한다.
        if let Err(error) = window.destroy() {
            eprintln!("Clearance: could not destroy the clearance window: {error}");
        } else if !wait_until_window_gone(&app).await {
            eprintln!("Clearance: the clearance window did not disappear in time");
        }

        let (status, changed) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.finalize_close(observation);
            let changed = outcome.status.revision != before;
            if let Some(Instruction::StartCheck {
                check_id,
                session,
                verify_url,
            }) = outcome.instruction
            {
                self.launch_check(&mut runtime, check_id, session, verify_url);
            }
            (outcome.status, changed)
        };
        if changed {
            self.publish(&status);
        }

        // 닫기 과정이 끝났다. 기다리던 열기 요청을 깨운다.
        self.lock_runtime().closing = false;
        self.close_done.notify_one();
    }

    /// 창이 실제로 사라졌을 때. 닫기 흐름에서 이미 넘긴 창이면 아무 일도 없다(진행
    /// 중인 최종 확인을 건드리지 않는다). 예상 밖 파괴면 확인을 취소하고
    /// `verifying`·`checking`을 `required`/`idle`로 되돌린다.
    fn on_destroyed(self: &Arc<Self>) {
        let (status, changed) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            runtime.open_window = None;
            let Some(outcome) = runtime.machine.window_destroyed() else {
                return;
            };
            runtime.cancel_check();
            (outcome.status.clone(), outcome.status.revision != before)
        };
        if changed {
            self.publish(&status);
        }
    }

    /// PageLoad Finished 관찰 처리. 쿠키·UA는 비동기로 읽어 온다.
    async fn handle_page_loaded(self: Arc<Self>, event_window: WebviewWindow) {
        // 창 열기(창 생성 → window_opened)가 끝날 때까지 기다린다. 초기 페이지
        // 로드가 window_opened보다 먼저 끝나도 관찰을 잃지 않는다.
        let _gate = self.window_gate.lock().await;
        let verify_url = {
            let runtime = self.lock_runtime();
            if !is_current_window(&runtime, &event_window) {
                return;
            }
            match runtime.machine.verification_url() {
                Some(url) => url.clone(),
                None => return,
            }
        };
        let Some(observation) = self.read_observation(&event_window, verify_url).await else {
            return;
        };
        let (status, changed) = {
            let mut runtime = self.lock_runtime();
            if !is_current_window(&runtime, &event_window) {
                return;
            }
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.page_load_observed(observation);
            let changed = outcome.status.revision != before;
            if let Some(Instruction::StartCheck {
                check_id,
                session,
                verify_url: check_url,
            }) = outcome.instruction
            {
                self.launch_check(&mut runtime, check_id, session, check_url);
            }
            (outcome.status, changed)
        };
        if changed {
            self.publish(&status);
        }
    }

    /// 확인 작업을 시작한다. 이전 확인 작업은 abort한다. 호출자는 런타임 잠금을
    /// 쥐고 있어야 한다(새 확인 번호와 작업 핸들이 원자적으로 바뀐다).
    fn launch_check(
        self: &Arc<Self>,
        runtime: &mut Runtime,
        check_id: u64,
        session: ClearanceSession,
        verify_url: Url,
    ) {
        runtime.cancel_check();
        let coordinator = Arc::clone(self);
        let task = tauri::async_runtime::spawn(async move {
            coordinator.run_check(check_id, session, verify_url).await;
        });
        runtime.check_task = Some(task);
    }

    /// 다운로드용 연결로 후보 세션을 확인하고 결과를 상태 기계에 넘긴다.
    async fn run_check(self: Arc<Self>, check_id: u64, session: ClearanceSession, verify_url: Url) {
        let result = self
            .transport
            .replace_session_if_verified(session, &verify_url)
            .await;
        let (status, changed, auto_close_window) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.check_finished(check_id, result);
            let changed = outcome.status.revision != before;
            let auto_close_window = outcome.instruction == Some(Instruction::CloseWindow);
            let window = if auto_close_window {
                runtime.open_window.take()
            } else {
                None
            };
            (outcome.status, changed, window)
        };
        if let Some(window) = auto_close_window {
            // 챌린지 때문에 연 창이 통과했다. 이 창만 없앤다.
            if let Err(error) = window.destroy() {
                eprintln!("Clearance: could not close the clearance window: {error}");
            }
        }
        if changed {
            self.publish(&status);
        }
    }

    /// 쿠키와 WebView2 User-Agent를 읽어 관찰값을 만든다.
    ///
    /// 쿠키가 하나도 없거나 쿠키를 읽지 못하면 `None`이다. User-Agent는
    /// `ICoreWebView2Settings2::UserAgent` 설정값 하나만 읽는다. UA를 읽지 못하면
    /// 빈 UA로 후보를 만든다. 이 후보는 다운로드용 연결 확인에서 걸러지므로 UA
    /// 없이 세션이 저장되는 일은 없다.
    async fn read_observation(
        &self,
        window: &WebviewWindow,
        cookie_url: Url,
    ) -> Option<ObservedSession> {
        let cookie_window = window.clone();
        // `WebviewWindow::cookies_for_url`은 Windows에서 UI 스레드에서 부르면
        // 교착한다. 블로킹 풀에서 읽고 이 async 작업은 결과만 기다린다.
        let cookies = match tauri::async_runtime::spawn_blocking(move || {
            cookie_window.cookies_for_url(cookie_url)
        })
        .await
        {
            Ok(Ok(cookies)) => cookies,
            Ok(Err(error)) => {
                eprintln!("Clearance: could not read WebView2 cookies: {error}");
                return None;
            }
            Err(error) => {
                eprintln!("Clearance: the WebView2 cookie read task failed: {error}");
                return None;
            }
        };
        if cookies.is_empty() {
            return None;
        }
        let cookie_pairs: Vec<(String, String)> = cookies
            .iter()
            .map(|cookie| (cookie.name().to_string(), cookie.value().to_string()))
            .collect();

        let user_agent = match read_settings_user_agent(window).await {
            Ok(user_agent) if !user_agent.trim().is_empty() => user_agent,
            Ok(_) => {
                eprintln!("Clearance: WebView2 returned an empty User-Agent value");
                String::new()
            }
            Err(error) => {
                eprintln!("Clearance: could not read the WebView2 User-Agent: {error}");
                String::new()
            }
        };
        ObservedSession::from_cookies(&cookie_pairs, &user_agent)
    }
}

#[async_trait]
impl ClearanceProvider for ClearanceCoordinator {
    /// 엔진 작업이 같은 출처에서 챌린지를 받았을 때 불린다.
    ///
    /// 받은 URL을 상태 기계에 알려 `required`(창이 열려 있으면 `verifying`)로
    /// 만들고 메인 창에 이벤트를 보낸다. 이 셸은 자동으로 세션을 갱신하지 않는다.
    /// 사용자가 인증 창에서 마친 뒤 URL을 다시 추가한다.
    async fn provide_clearance(&self, challenged_url: Url) -> ClearanceOutcome {
        let (status, changed) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let status = runtime.machine.challenge_received(challenged_url);
            (status.clone(), status.revision != before)
        };
        if changed {
            self.publish(&status);
        }
        ClearanceOutcome::Unavailable
    }
}

/// 지금 기계가 열린 창으로 알고 있는 네이티브 창과 같은 창인지 확인한다.
/// 닫힌 뒤 다시 연 창과 구분하려면 HWND를 비교해야 한다.
fn is_current_window(runtime: &Runtime, event_window: &WebviewWindow) -> bool {
    runtime
        .open_window
        .as_ref()
        .is_some_and(|current| same_native_window(current, event_window))
}

/// 창이 관리자에서 사라질 때까지 잠깐 기다린다. `destroy()`는 이벤트 루프로
/// 메시지를 보내므로 호출 직후에는 아직 등록되어 있을 수 있다.
async fn wait_until_window_gone(app: &AppHandle) -> bool {
    let started = std::time::Instant::now();
    while app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_some() {
        if started.elapsed() >= WINDOW_GONE_TIMEOUT {
            return false;
        }
        tokio::time::sleep(WINDOW_GONE_POLL).await;
    }
    true
}

/// 확보한 창을 앞으로 가져온다. 위치·크기는 건드리지 않고 최소화만 되돌린다.
/// 숨김은 되돌리지 않는다: 숨겨진 창은 닫는 중이므로 열기 요청은 새 창을 기다린다.
fn focus_clearance_window(window: &WebviewWindow) -> Result<(), EngineError> {
    let result = (|| -> tauri::Result<()> {
        if window.is_minimized().unwrap_or(false) {
            window.unminimize()?;
        }
        window.set_focus()?;
        Ok(())
    })();
    result.map_err(|error| {
        internal_error(&format!(
            "Could not bring the clearance window to the front: {error}"
        ))
    })
}

fn internal_error(message: &str) -> EngineError {
    EngineError::new(ErrorCode::InternalError, message)
}

/// 인증 창 데이터 폴더를 만들지 못했을 때의 거부 오류. 경로를 함께 싣는다.
fn data_dir_error(path: &Path, reason: &str) -> EngineError {
    let mut error = EngineError::new(
        ErrorCode::IoError,
        format!("Could not create or access the clearance data folder: {reason}"),
    );
    error.path = Some(path.display().to_string());
    error
}

/// 인증 창 자체를 만들지 못했을 때의 거부 오류(`clearance_unavailable`).
fn window_build_error(reason: &str) -> EngineError {
    EngineError::new(
        ErrorCode::ClearanceUnavailable,
        format!("Could not open the clearance window: {reason}"),
    )
}

/// 인증 창 데이터 폴더를 만든다. 파일 시스템 작업은 블로킹 풀에서 한다.
async fn ensure_data_dir(path: &Path) -> Result<(), String> {
    let path = path.to_path_buf();
    match tauri::async_runtime::spawn_blocking(move || std::fs::create_dir_all(&path)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(windows)]
fn same_native_window(a: &WebviewWindow, b: &WebviewWindow) -> bool {
    match (a.hwnd(), b.hwnd()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(not(windows))]
fn same_native_window(a: &WebviewWindow, b: &WebviewWindow) -> bool {
    a.label() == b.label()
}

/// `ICoreWebView2Settings2::UserAgent()`를 메인 스레드에서 읽어 oneshot으로 돌려준다.
///
/// 이 함수는 `with_webview` 결과를 기다리므로 반드시 async 작업(메인 스레드가 아닌
/// 곳)에서 불러야 한다.
#[cfg(windows)]
async fn read_settings_user_agent(window: &WebviewWindow) -> Result<String, String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2;
    use windows_core::{Interface, PWSTR};

    let (sender, receiver) = tokio::sync::oneshot::channel::<Result<String, String>>();
    window
        .with_webview(move |platform| {
            let value: Result<String, String> = (|| {
                // SAFETY: WebView2 컨트롤러와 설정 인터페이스는 `with_webview`가
                // 넘겨준 유효한 COM 포인터다. 문자열은 `take_pwstr`가 해제한다.
                let core = unsafe { platform.controller().CoreWebView2() }
                    .map_err(|error| error.to_string())?;
                let settings = unsafe { core.Settings() }.map_err(|error| error.to_string())?;
                let settings: ICoreWebView2Settings2 =
                    settings.cast().map_err(|error| error.to_string())?;
                let mut raw = PWSTR::null();
                unsafe { settings.UserAgent(&mut raw) }.map_err(|error| error.to_string())?;
                Ok(webview2_com::take_pwstr(raw))
            })();
            let _ = sender.send(value);
        })
        .map_err(|error| error.to_string())?;

    match tokio::time::timeout(WEBVIEW_SETUP_TIMEOUT, receiver).await {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => Err("the WebView2 User-Agent callback was dropped".to_string()),
        Err(_) => Err("timed out waiting for the WebView2 User-Agent".to_string()),
    }
}

#[cfg(not(windows))]
async fn read_settings_user_agent(_window: &WebviewWindow) -> Result<String, String> {
    Err("WebView2 is only available on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clearance_state::ClearanceState;

    fn url(raw: &str) -> Url {
        raw.parse().expect("valid test URL")
    }

    fn origin(raw: &str) -> SiteOrigin {
        SiteOrigin::from_url(&url(raw)).expect("valid test origin")
    }

    #[test]
    fn the_configured_loopback_origin_is_the_only_site_origin_allowed() {
        let site = origin("http://127.0.0.1:48777/");
        assert!(is_allowed_clearance_navigation(
            &url("http://127.0.0.1:48777/"),
            &site
        ));
        assert!(is_allowed_clearance_navigation(
            &url("http://127.0.0.1:48777/articles/42?x=1#top"),
            &site
        ));
        // 다른 포트, 다른 호스트 표기, http→https 승격, 하위 도메인은 모두 다른 출처다.
        assert!(!is_allowed_clearance_navigation(
            &url("http://127.0.0.1:48778/"),
            &site
        ));
        assert!(!is_allowed_clearance_navigation(
            &url("http://localhost:48777/"),
            &site
        ));
        assert!(!is_allowed_clearance_navigation(
            &url("https://127.0.0.1:48777/"),
            &site
        ));
        assert!(!is_allowed_clearance_navigation(
            &url("http://evil.example/"),
            &site
        ));
    }

    #[test]
    fn only_https_challenges_cloudflare_com_is_allowed_besides_the_site() {
        let site = origin("https://hentaipaw.com/");
        for allowed in [
            "https://challenges.cloudflare.com/",
            "https://challenges.cloudflare.com/turnstile/v0/api.js?onload=cb",
            "https://challenges.cloudflare.com:443/cdn-cgi/challenge-platform/x",
        ] {
            assert!(
                is_allowed_clearance_navigation(&url(allowed), &site),
                "{allowed}"
            );
        }
        for blocked in [
            "http://challenges.cloudflare.com/",
            "https://challenges.cloudflare.com:8443/",
            "https://challenges.cloudflare.com.evil.example/",
            "https://evil.challenges.cloudflare.com/",
            "https://www.cloudflare.com/",
            "https://challenges.cloudflare.com@evil.example/",
            "about:blank",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(
                !is_allowed_clearance_navigation(&url(blocked), &site),
                "{blocked}"
            );
        }
    }

    #[test]
    fn the_production_site_origin_is_not_required_to_be_loopback() {
        let site = origin("https://hentaipaw.com/");
        assert!(is_allowed_clearance_navigation(
            &url("https://hentaipaw.com/articles/1"),
            &site
        ));
        assert!(!is_allowed_clearance_navigation(
            &url("http://hentaipaw.com/articles/1"),
            &site
        ));
        assert!(!is_allowed_clearance_navigation(
            &url("https://hentaipaw.com:8443/articles/1"),
            &site
        ));
    }

    fn test_coordinator() -> Arc<ClearanceCoordinator> {
        let site_home = url("http://127.0.0.1:48777/");
        let site_origin = SiteOrigin::from_url(&site_home).expect("origin");
        let transport =
            Arc::new(ReqwestSiteTransport::loopback_only(site_origin.clone()).expect("transport"));
        Arc::new(ClearanceCoordinator::new(
            site_home,
            site_origin,
            std::env::temp_dir().join("hentaipaw-clearance-unit-test"),
            transport,
        ))
    }

    #[tokio::test]
    async fn provider_reports_a_challenge_as_required_and_never_renews() {
        let coordinator = test_coordinator();
        assert_eq!(coordinator.status().state, ClearanceState::Idle);

        let outcome = coordinator
            .provide_clearance(url("http://127.0.0.1:48777/articles/42"))
            .await;
        assert_eq!(outcome, ClearanceOutcome::Unavailable);

        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
        assert!(status.error.is_none());

        // 같은 required에서 URL만 바뀌면 revision은 그대로다.
        let outcome = coordinator
            .provide_clearance(url("http://127.0.0.1:48777/viewer?articleId=42"))
            .await;
        assert_eq!(outcome, ClearanceOutcome::Unavailable);
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
    }

    #[tokio::test]
    async fn opening_without_an_attached_app_is_an_internal_error_and_keeps_state() {
        let coordinator = test_coordinator();
        let error = coordinator
            .open_window()
            .await
            .expect_err("an unattached coordinator cannot open a window");
        assert_eq!(error.code, ErrorCode::InternalError);
        assert_eq!(coordinator.status().state, ClearanceState::Idle);
        assert_eq!(coordinator.status().revision, 0);
    }

    #[test]
    fn window_open_failures_use_the_contract_error_codes() {
        let path =
            std::path::Path::new(r"C:\Users\smoke\AppData\Local\hentaipaw-downloader\clearance");
        let io_error = data_dir_error(path, "permission denied");
        assert_eq!(io_error.code, ErrorCode::IoError);
        assert_eq!(
            io_error.path.as_deref(),
            Some(path.to_string_lossy().as_ref())
        );
        assert!(
            io_error.message.contains("clearance data folder"),
            "{io_error:?}"
        );
        assert!(!io_error.message.to_lowercase().contains("cookie"));

        let build_error = window_build_error("WebView2 is unavailable");
        assert_eq!(build_error.code, ErrorCode::ClearanceUnavailable);
        assert!(build_error.path.is_none());
        assert!(
            build_error
                .message
                .contains("Could not open the clearance window"),
            "{build_error:?}"
        );
    }

    #[tokio::test]
    async fn a_data_folder_that_cannot_be_created_is_reported_as_io_error_with_its_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let blocker = temp.path().join("not-a-folder");
        std::fs::write(&blocker, b"x").expect("write blocker file");
        let data_dir = blocker.join("clearance");

        let reason = ensure_data_dir(&data_dir)
            .await
            .expect_err("a path under a regular file cannot become a directory");
        let error = data_dir_error(&data_dir, &reason);
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(
            error.path.as_deref(),
            Some(data_dir.to_string_lossy().as_ref())
        );
    }
}
