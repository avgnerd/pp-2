//! 인증 창과 **Clearance Session** 확인을 조율하는 셸 어댑터.
//!
//! 순수 상태 전이·단일 비행 규칙은 [`crate::clearance_state`]에 있다. 이 모듈은
//! 그 상태 기계가 요청하는 일을 실제 Tauri/WebView2에서 실행하고, 결과를 다시
//! 상태 기계에 넘긴다.
//!
//! 스레드 규칙:
//! - `on_page_load`, `on_window_event`, `on_navigation` 콜백은 메인(UI) 스레드에서
//!   돈다. 여기서는 오래 걸리는 일을 하지 않고 비동기 작업을 띄우기만 한다.
//! - `on_navigation`(`NavigationStarting`)의 취소는 페이지 커밋만 막고 GET 요청은
//!   이미 나갈 수 있다. 그래서 `with_webview`에서 `WebResourceRequested`(DOCUMENT)를
//!   직접 등록해 허용 목록 밖 문서 요청을 합성 403으로 막는다.
//! - `cookies_for_url`은 Windows WebView2에서 UI 스레드에서 부르면 교착하므로
//!   블로킹 풀(`spawn_blocking`)에서 읽는다.
//! - `with_webview`는 메인 스레드로 디스패치되므로 요청 가드 설치와 UA 문자열은
//!   oneshot 채널로 async 작업이 받아 온다.
//! - 확인(`replace_session_if_verified`)은 `verify_gate`로 한 번에 하나만 돌린다.
//! - 쿠키 이름·값과 세션은 로그·오류·상태 어디에도 내보내지 않는다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    ClearanceMachine, ClearanceStatus, CloseOutcome, CloseRequestOutcome, ObservedSession,
    OpenRequest, PageLoadOutcome,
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

/// WebView2 설정(User-Agent) 조회와 요청 가드 설치를 기다리는 최대 시간.
const WEBVIEW_SETUP_TIMEOUT: Duration = Duration::from_secs(5);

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

/// `WebResourceRequested` 가드가 요청 URL을 통과시킬지 판단한다.
///
/// DOCUMENT/SUBDOCUMENT 요청에만 쓰므로 탐색 허용 목록과 같은 기준을 쓴다. URL로
/// 해석할 수 없는 요청은 허용하지 않는다.
fn clearance_request_allowed(uri: &str, site_origin: &SiteOrigin) -> bool {
    Url::parse(uri).is_ok_and(|url| is_allowed_clearance_navigation(&url, site_origin))
}

/// 인증 창·확인 상태를 소유하는 조정자.
///
/// 엔진의 [`ClearanceProvider`]로 주입되고, `get_clearance_status`와
/// `open_clearance_window` 명령도 이 객체를 공유한다.
pub struct ClearanceCoordinator {
    /// `setup`에서 한 번 붙인다. 테스트에서는 비어 있을 수 있다.
    app: OnceLock<AppHandle>,
    machine: Mutex<ClearanceMachine>,
    /// 설정된 사이트 첫 화면. 쿠키 조회와 검증 URL의 기본값이다.
    site_home: Url,
    site_origin: SiteOrigin,
    /// 인증 창 전용 WebView2 user-data 디렉터리(`<data root>\clearance`).
    data_dir: PathBuf,
    /// loopback 로컬 E2E에서만 채워지는 CDP 인자.
    browser_args: Option<String>,
    /// 다운로드용 연결을 확인하는 데 쓰는 전송. 엔진과 같은 객체다.
    transport: Arc<ReqwestSiteTransport>,
    /// 창 생성·열기를 한 번에 하나만 실행한다(더블클릭에도 창 하나).
    window_gate: tokio::sync::Mutex<()>,
    /// `replace_session_if_verified` 호출을 한 번에 하나만 실행한다.
    verify_gate: tokio::sync::Mutex<()>,
    /// 지금 결과를 기다리는 확인 id. 0이면 기다리는 확인이 없다.
    current_check: AtomicU64,
    /// 다음 Destroyed를 정상 닫힘(`window_closed`)으로 처리할지.
    expect_normal_close: AtomicBool,
    /// 마지막으로 메인 창에 보낸 revision. 이벤트 순서를 단조로 유지한다.
    last_emitted_revision: Mutex<u64>,
    /// WebView2가 실제 요청에 보낸 User-Agent. 응답 관찰로 얻은 최신 값.
    last_request_user_agent: Arc<Mutex<Option<String>>>,
}

impl ClearanceCoordinator {
    /// 사이트 홈·출처·데이터 폴더·E2E 인자·공유 전송으로 조정자를 만든다.
    /// 초기 상태는 revision 0의 `idle`이다.
    pub fn new(
        site_home: Url,
        site_origin: SiteOrigin,
        data_dir: PathBuf,
        browser_args: Option<String>,
        transport: Arc<ReqwestSiteTransport>,
    ) -> Self {
        let machine = ClearanceMachine::new(site_home.clone());
        let last_emitted_revision = Mutex::new(machine.status().revision);
        Self {
            app: OnceLock::new(),
            machine: Mutex::new(machine),
            site_home,
            site_origin,
            data_dir,
            browser_args,
            transport,
            window_gate: tokio::sync::Mutex::new(()),
            verify_gate: tokio::sync::Mutex::new(()),
            current_check: AtomicU64::new(0),
            expect_normal_close: AtomicBool::new(false),
            last_emitted_revision,
            last_request_user_agent: Arc::new(Mutex::new(None)),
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
        self.lock_machine().status()
    }

    fn lock_machine(&self) -> MutexGuard<'_, ClearanceMachine> {
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 바뀐 상태를 메인 창에만 보낸다.
    ///
    /// revision이 지난 상태보다 크지 않으면(같은 revision의 중복 발행 포함) 보내지
    /// 않는다. `emit_to`는 JS 리스너가 있으면 메인 스레드 실행을 기다릴 수 있으므로
    /// 발행 기록 잠금은 emit 전에 놓는다. 메인 스레드의 창 이벤트 처리와 이 잠금이
    /// 서로를 기다리는 교착을 막기 위해서다. 두 발행이 뒤바뀌어 도착해도 화면은
    /// revision이 큰 상태만 반영한다.
    fn publish(&self, status: &ClearanceStatus) {
        let app = {
            let mut last = self
                .last_emitted_revision
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if status.revision <= *last {
                return;
            }
            *last = status.revision;
            self.app.get().cloned()
        };
        if let Some(app) = app {
            if let Err(error) = app.emit_to(
                EventTarget::labeled(MAIN_WINDOW_LABEL),
                CLEARANCE_CHANGED_EVENT,
                status,
            ) {
                eprintln!("Failed to emit clearance-changed: {error}");
            }
        }
    }

    /// 인증 창을 연다. 이미 열려 있으면 위치·크기를 유지한 채 앞으로 가져온다.
    ///
    /// 데이터 폴더를 만들지 못하면 `io_error`(경로 포함), 창을 만들지 못하면
    /// `clearance_unavailable`, 그 밖의 내부 실패는 `internal_error`로 거부한다.
    /// 거부할 때는 상태와 revision을 바꾸지 않는다. `verifying` 전환은 창 생성이
    /// 성공한 뒤에만 일어난다.
    ///
    /// async 명령에서 호출하는 비동기 함수다. 창 생성(`WebviewWindowBuilder::build`)은
    /// 이벤트 루프 스레드에 위임되고, 이 함수는 그 결과를 기다릴 뿐 동기 명령
    /// 스레드나 UI 스레드를 막지 않는다.
    pub async fn open_window(self: &Arc<Self>) -> Result<(), EngineError> {
        // 동시에 눌러도 창은 하나만 만든다. 두 번째 호출은 이 뮤텍스 뒤에서 기다렸다가
        // 이미 만들어진 창을 보고 앞으로 가져오기만 한다.
        let _gate = self.window_gate.lock().await;

        let Some(app) = self.app.get().cloned() else {
            return Err(internal_error(
                "The clearance coordinator is not attached to the running application.",
            ));
        };

        if let Some(existing) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) {
            return focus_clearance_window(&existing);
        }

        let mut request = self.lock_machine().begin_open();
        if matches!(request, OpenRequest::FocusExisting) {
            // 상태는 창이 열린 것으로 아는데 네이티브 창이 없다(파괴 이벤트 처리
            // 지연 등). 상태를 정리한 뒤 새로 열 계획을 세운다.
            self.current_check.store(0, Ordering::SeqCst);
            let status = self.lock_machine().window_destroyed();
            self.publish(&status);
            request = self.lock_machine().begin_open();
        }
        let OpenRequest::Create { url, .. } = request else {
            return Err(internal_error(
                "The clearance window could not be reconciled with the current state.",
            ));
        };

        // 데이터 폴더는 필요할 때(인증 창을 열 때) 만든다. 실패하면 상태는 그대로
        // 두고 io_error와 경로를 돌려준다.
        if let Err(reason) = ensure_data_dir(&self.data_dir).await {
            let status = self.lock_machine().open_failed();
            self.publish(&status);
            return Err(data_dir_error(&self.data_dir, &reason));
        }

        *self
            .last_request_user_agent
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;

        match self.build_window(&app, &url).await {
            Ok(_window) => {
                // 창이 실제로 만들어진 뒤에만 verifying으로 전이한다.
                self.expect_normal_close.store(false, Ordering::SeqCst);
                let status = self.lock_machine().window_opened();
                self.publish(&status);
                Ok(())
            }
            Err(error) => {
                // 창을 만들지 못했다. 상태와 revision은 그대로다.
                let status = self.lock_machine().open_failed();
                self.publish(&status);
                Err(window_build_error(&error))
            }
        }
    }

    /// 인증 창 빌더를 만들고 창을 화면에 띄운다.
    ///
    /// 페이지에 앱 스크립트나 안내를 주입하지 않는다(초기화 스크립트·eval 없음).
    /// 이동 허용 목록, 문서 요청 가드, 새 창 차단, 다운로드 차단, 페이지 로드
    /// 콜백만 등록한다.
    async fn build_window(
        self: &Arc<Self>,
        app: &AppHandle,
        url: &Url,
    ) -> Result<WebviewWindow, String> {
        let site_origin = self.site_origin.clone();
        let page_load_coordinator = Arc::clone(self);
        let mut builder = WebviewWindowBuilder::new(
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
        // 위치를 정하기 전에 보이면 깜빡인다. 만든 뒤 물리 좌표로 옮기고 보여 준다.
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
                let page_url = payload.url().clone();
                // 콜백은 메인 스레드에서 돈다. 쿠키·UA 읽기와 상태 처리는 비동기
                // 작업으로 넘겨 콜백을 즉시 돌려보낸다.
                tauri::async_runtime::spawn(async move {
                    coordinator.handle_page_loaded(window, page_url).await;
                });
            }
        });
        if let Some(browser_args) = &self.browser_args {
            builder = builder.additional_browser_args(browser_args);
        }
        let window = builder.build().map_err(|error| error.to_string())?;

        // 닫기 요청과 파괴를 받는다. 콜백은 메인 스레드에서 돌므로 오래 걸리는
        // 일은 하지 않고, 실제 읽기·확인은 비동기 작업으로 넘긴다.
        let event_coordinator = Arc::clone(self);
        window.on_window_event(move |event| event_coordinator.on_window_event(event));

        // 허용 목록 밖 요청을 네트워크로 보내기 전에 막는 WebView2 요청 가드와
        // 실제 요청 User-Agent 관찰자를 설치한다. 설치가 끝난 뒤에 창을 보여 준다.
        if let Err(error) = self.install_webview_guards(&window).await {
            eprintln!("Clearance: could not install the WebView2 request guards: {error}");
            let _ = window.destroy();
            return Err(format!(
                "could not install the clearance request guard: {error}"
            ));
        }

        // 메인 창이 놓인 모니터 작업 영역 안, 메인 창 중앙에 둔다. 모니터 정보를
        // 얻지 못하면 위에서 지정한 `.center()`가 그대로 남는다.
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

        Ok(window)
    }

    /// 창 이벤트 콜백. 메인 스레드에서 불리므로 여기서 기다리지 않는다.
    fn on_window_event(self: &Arc<Self>, event: &WindowEvent) {
        match event {
            WindowEvent::CloseRequested { api, .. } => self.on_close_requested(api),
            WindowEvent::Destroyed => self.on_destroyed(),
            _ => {}
        }
    }

    /// 사용자가 창을 닫으려 할 때. 닫기 전 최종 확인이 필요하면 닫기를 막고
    /// 쿠키·UA 읽기를 비동기로 시작한다.
    fn on_close_requested(self: &Arc<Self>, api: &CloseRequestApi) {
        let outcome = self.lock_machine().close_requested();
        match outcome {
            CloseRequestOutcome::AllowClose => {
                // 추가 확인 없이 닫힌다. Destroyed에서 window_closed()로 정리한다.
                self.expect_normal_close.store(true, Ordering::SeqCst);
                self.current_check.store(0, Ordering::SeqCst);
            }
            CloseRequestOutcome::Wait => {
                // 닫기 처리나 최종 확인이 이미 진행 중이다. 창을 유지한다.
                api.prevent_close();
            }
            CloseRequestOutcome::ReadFinalSession => {
                api.prevent_close();
                // 진행 중·대기 중 페이지 로드 확인은 여기서 무효가 된다.
                // 최종 확인이 항상 이긴다. 최종 확인을 시작하면 current_check가
                // 새 id로 바뀐다.
                self.current_check.store(0, Ordering::SeqCst);
                // 지금 닫으려는 창을 붙잡아 둔다. 비동기 작업이 늦게 돌 때 새로 열린
                // 창의 쿠키를 대신 읽고 닫아 버리지 않도록, 현재 창과 같은지 확인한다.
                let Some(app) = self.app.get() else {
                    return;
                };
                let Some(window) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) else {
                    return;
                };
                let coordinator = Arc::clone(self);
                tauri::async_runtime::spawn(async move {
                    coordinator.finish_close(window).await;
                });
            }
        }
    }

    /// 닫기 직전 최종 관찰을 읽고 닫기를 진행한다.
    async fn finish_close(self: Arc<Self>, window: WebviewWindow) {
        let cookie_url = self.observation_url();
        let observation = self.read_observation(&window, cookie_url).await;
        // 읽는 사이에 창이 사라지고 새 창이 열렸을 수 있다. 상태 잠금 안에서 현재
        // 창인지 확인해, 옛 창의 관찰값으로 새 창을 닫지 않는다.
        let outcome = {
            let mut machine = self.lock_machine();
            if !self.is_current_window(&window) {
                // 창이 이미 사라졌다. 상태 정리는 Destroyed가 맡는다.
                return;
            }
            machine.finalize_close(observation)
        };
        match outcome {
            CloseOutcome::CloseNow { status } => {
                self.publish(&status);
                self.request_window_close(&window);
            }
            CloseOutcome::StartCheck {
                check_id,
                session,
                verify_url,
                status,
            } => {
                self.publish(&status);
                self.spawn_check(check_id, session, verify_url);
            }
            CloseOutcome::Wait { status } => {
                // 중복 close 처리 방어. prevent_close는 이미 걸려 있고 진행 중인
                // 최종 확인이 끝나면 그 결과가 창을 닫는다.
                self.publish(&status);
            }
        }
    }

    /// 정상적인 창 닫기를 요청한다. `close()`는 CloseRequested를 다시 발생시켜
    /// 상태 기계가 `AllowClose`를 돌려주는 경로를 타고, 그 뒤 Destroyed에서
    /// `window_closed()`로 정리된다.
    fn request_window_close(&self, window: &WebviewWindow) {
        if let Err(error) = window.close() {
            eprintln!("Clearance: could not request the clearance window to close: {error}");
            // close 요청 자체가 실패하면 예상 밖 파괴로 상태를 망가뜨리지 않고
            // 정상 닫힘으로 표시한 뒤 직접 파괴한다.
            self.expect_normal_close.store(true, Ordering::SeqCst);
            if let Err(error) = window.destroy() {
                eprintln!("Clearance: could not destroy the clearance window: {error}");
            }
        }
    }

    /// 창이 실제로 사라졌을 때. 정상 닫힘은 `window_closed`, 예상 밖 파괴(OS/메인
    /// 창 종료 등)는 `window_destroyed`로 상태를 정리한다.
    fn on_destroyed(&self) {
        let normal = self.expect_normal_close.swap(false, Ordering::SeqCst);
        let status = if normal {
            // 최종 확인 결과를 기다리는 중 먼저 닫힌 경우 checking과 진행 중 최종
            // 확인을 유지한다. 그 밖에는 열림·닫기 상태만 정리한다.
            self.lock_machine().window_closed()
        } else {
            self.current_check.store(0, Ordering::SeqCst);
            self.lock_machine().window_destroyed()
        };
        self.publish(&status);
    }

    /// PageLoad Finished 관찰 처리. 쿠키·UA는 이미 비동기로 읽어 왔다.
    async fn handle_page_loaded(self: Arc<Self>, event_window: WebviewWindow, _page_url: Url) {
        // 창 열기(창 생성 → window_opened)가 끝날 때까지 기다린다. 초기 페이지
        // 로드가 window_opened보다 먼저 끝나도 관찰을 잃지 않고, 이전 창에서 늦게
        // 도착한 이벤트는 HWND가 달라 무시된다.
        let _gate = self.window_gate.lock().await;
        if !self.is_current_window(&event_window) {
            return;
        }
        // 쿠키는 사이트 홈이 아니라 이 창을 열 때 기억한 검증 URL(챌린지 URL,
        // 없으면 사이트 홈)로 읽는다. 경로 한정 쿠키도 빠뜨리지 않기 위해서다.
        let cookie_url = self.observation_url();
        let Some(observation) = self.read_observation(&event_window, cookie_url).await else {
            return;
        };
        // 쿠키·UA를 읽는 동안 창이 사라졌거나 다른 창으로 바뀌었을 수 있다.
        if !self.is_current_window(&event_window) {
            return;
        }
        let outcome = self.lock_machine().page_load_observed(observation);
        match outcome {
            PageLoadOutcome::Ignored | PageLoadOutcome::NoCheck => {}
            PageLoadOutcome::Queued { status } => self.publish(&status),
            PageLoadOutcome::StartCheck {
                check_id,
                session,
                verify_url,
                status,
            } => {
                self.publish(&status);
                self.spawn_check(check_id, session, verify_url);
            }
        }
    }

    /// 이벤트를 보낸 창이 지금 등록된 인증 창과 같은 네이티브 창인지 확인한다.
    /// Tauri의 `WebviewWindow` 비교는 레이블만 보므로 닫힌 뒤 다시 연 창과
    /// 구분하지 못한다. HWND로 비교한다.
    fn is_current_window(&self, event_window: &WebviewWindow) -> bool {
        let Some(app) = self.app.get() else {
            return false;
        };
        let Some(current) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) else {
            return false;
        };
        same_native_window(&current, event_window)
    }

    /// 쿠키를 조회할 URL. 창을 열 때 기억한 검증 URL(챌린지 URL, 없으면 사이트
    /// 홈)이다. 검증도 같은 URL로 하므로 관찰과 확인이 같은 출처·경로를 본다.
    fn observation_url(&self) -> Url {
        self.lock_machine()
            .verification_url()
            .cloned()
            .unwrap_or_else(|| self.site_home.clone())
    }

    /// 쿠키와 WebView2 User-Agent를 읽어 관찰값을 만든다.
    ///
    /// 쿠키가 하나도 없거나 쿠키를 읽지 못하면 `None`이다. UA를 읽지 못하면 빈 UA로
    /// 후보 세션을 만든다. 이 후보는 다운로드용 연결 확인에서 `UnexpectedContent`로
    /// 거절되어 `failed`가 되므로, UA 없이 세션이 저장되는 일은 없다.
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

        let user_agent = self.user_agent(window).await;
        ObservedSession::from_cookies(&cookie_pairs, &user_agent)
    }

    /// 세션을 받은 WebView2의 User-Agent를 구한다.
    ///
    /// 우선 응답 관찰로 잡은 실제 요청 `User-Agent` 헤더 값을 쓰고, 아직 없으면
    /// `ICoreWebView2Settings2::UserAgent()`에서 읽는다(WebView2 문서상 기본값은
    /// Edge의 기본 User-Agent). 어느 쪽도 못 읽으면 빈 문자열을 돌려주고 로그를
    /// 남긴다. 쿠키나 세션 내용은 로그에 남기지 않는다.
    async fn user_agent(&self, window: &WebviewWindow) -> String {
        if let Some(user_agent) = self
            .last_request_user_agent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            if !user_agent.trim().is_empty() {
                return user_agent;
            }
        }
        match read_settings_user_agent(window).await {
            Ok(user_agent) if !user_agent.trim().is_empty() => user_agent,
            Ok(_) => {
                eprintln!("Clearance: WebView2 returned an empty User-Agent value");
                String::new()
            }
            Err(error) => {
                eprintln!("Clearance: could not read the WebView2 User-Agent: {error}");
                String::new()
            }
        }
    }

    /// WebView2 요청 가드와 User-Agent 관찰자를 설치하고, 설치가 끝날 때까지 기다린다.
    ///
    /// `on_navigation`이 쓰는 `NavigationStarting`의 `SetCancel(true)`는 페이지 이동
    /// 커밋만 막을 뿐 GET 요청은 이미 나갈 수 있다(WebView2 문서·실측). 같은 호스트의
    /// 다른 포트는 브라우저 쿠키를 공유하므로 그대로 두면 금지 출처에 쿠키가 실린
    /// 요청이 도달한다. 그래서 DOCUMENT/SUBDOCUMENT 요청을 네트워크로 보내기 전에
    /// `WebResourceRequested`로 가로채, 허용 목록 밖 URL은 합성 403 응답으로 바꾼다.
    ///
    /// 창 생성 직후에 등록하므로 첫 탐색의 리다이렉트 홉은 `on_navigation`에만
    /// 의존한다. 페이지가 뜬 뒤의 리다이렉트·스크립트 이동은 이 가드가 막는다.
    ///
    /// 같은 `with_webview` 콜백에서 실제 요청 `User-Agent` 헤더 관찰도 등록한다
    /// (설정값 읽기의 보강). `with_webview`는 메인 스레드로 디스패치되므로 watchdog을
    /// 두고 oneshot으로 설치 완료를 기다린다.
    async fn install_webview_guards(&self, window: &WebviewWindow) -> Result<(), String> {
        #[cfg(windows)]
        {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_2, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            };
            use webview2_com::{
                take_pwstr, WebResourceRequestedEventHandler,
                WebResourceResponseReceivedEventHandler,
            };
            use windows_core::{Interface, HSTRING, PWSTR};

            let site_origin = self.site_origin.clone();
            let captured = Arc::clone(&self.last_request_user_agent);
            let (sender, receiver) = tokio::sync::oneshot::channel::<Result<(), String>>();

            window
                .with_webview(move |platform| {
                    let registration: Result<(), String> = (|| {
                        let core = unsafe { platform.controller().CoreWebView2() }
                            .map_err(|error| error.to_string())?;
                        let environment = platform.environment();

                        // 1) 요청 가드: 문서(DOCUMENT) 요청을 보내기 전에 가로챈다.
                        //    webview2-com-sys 0.39.1의 리소스 컨텍스트 목록에는
                        //    SUBDOCUMENT가 없다(문서 요청은 DOCUMENT로 분류된다).
                        unsafe {
                            core.AddWebResourceRequestedFilter(
                                &HSTRING::from("*"),
                                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
                            )
                        }
                        .map_err(|error| error.to_string())?;

                        let guard =
                            WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                                let Some(args) = args else {
                                    return Ok(());
                                };
                                let uri = unsafe {
                                    let request = args.Request()?;
                                    let mut raw = PWSTR::null();
                                    request.Uri(&mut raw)?;
                                    take_pwstr(raw)
                                };
                                if clearance_request_allowed(&uri, &site_origin) {
                                    return Ok(());
                                }
                                // 허용 목록 밖 요청은 네트워크로 보내지 않고 403으로 끝낸다.
                                // URL이나 쿠키는 로그에 남기지 않는다.
                                let status = HSTRING::from("Forbidden");
                                let message = HSTRING::from("blocked by the clearance allowlist");
                                let response = unsafe {
                                    environment
                                        .CreateWebResourceResponse(None, 403, &status, &message)
                                }?;
                                unsafe { args.SetResponse(&response)? };
                                eprintln!(
                                    "Clearance: blocked a request outside the clearance allowlist"
                                );
                                Ok(())
                            }));
                        let mut guard_token = 0i64;
                        unsafe { core.add_WebResourceRequested(&guard, &mut guard_token) }
                            .map_err(|error| error.to_string())?;

                        // 2) 실제 요청의 User-Agent를 관찰해 설정값 읽기를 보강한다.
                        let core2: ICoreWebView2_2 = core
                            .cast()
                            .map_err(|error: windows_core::Error| error.to_string())?;
                        let observer = WebResourceResponseReceivedEventHandler::create(Box::new(
                            move |_, args| {
                                let Some(args) = args else {
                                    return Ok(());
                                };
                                let user_agent = unsafe {
                                    let request = args.Request()?;
                                    let headers = request.Headers()?;
                                    let mut raw = PWSTR::null();
                                    if headers
                                        .GetHeader(&HSTRING::from("User-Agent"), &mut raw)
                                        .is_ok()
                                    {
                                        Some(take_pwstr(raw))
                                    } else {
                                        None
                                    }
                                };
                                if let Some(user_agent) = user_agent {
                                    if !user_agent.trim().is_empty() {
                                        if let Ok(mut slot) = captured.lock() {
                                            *slot = Some(user_agent);
                                        }
                                    }
                                }
                                Ok(())
                            },
                        ));
                        let mut observer_token = 0i64;
                        unsafe {
                            core2.add_WebResourceResponseReceived(&observer, &mut observer_token)
                        }
                        .map_err(|error| error.to_string())?;
                        Ok(())
                    })();
                    let _ = sender.send(registration);
                })
                .map_err(|error| error.to_string())?;

            match tokio::time::timeout(WEBVIEW_SETUP_TIMEOUT, receiver).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err("the WebView2 guard setup callback was dropped".to_string()),
                Err(_) => Err("timed out installing the WebView2 request guards".to_string()),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = window;
            eprintln!(
                "Clearance: WebView2 is only available on Windows; request guards are unavailable"
            );
            Err("WebView2 is only available on Windows".to_string())
        }
    }

    /// 확인 하나를 시작한다. 확인은 `verify_gate`로 직렬화된다.
    fn spawn_check(self: &Arc<Self>, check_id: u64, session: ClearanceSession, verify_url: Url) {
        self.current_check.store(check_id, Ordering::SeqCst);
        let coordinator = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            coordinator.run_check(check_id, session, verify_url).await;
        });
    }

    /// 다운로드용 연결로 후보 세션을 확인하고 결과를 상태 기계에 넘긴다.
    ///
    /// 확인은 한 번에 하나만 돌린다. `verify_gate`를 잡은 뒤 이 확인이 이미
    /// 무효화됐으면(닫기 요청·파괴·새 확인으로 교체) 전송을 건드리지 않고
    /// `check_finished`도 부르지 않는다. 상태 기계는 그런 확인 id를 이미 버렸다.
    async fn run_check(self: Arc<Self>, check_id: u64, session: ClearanceSession, verify_url: Url) {
        let _serial = self.verify_gate.lock().await;
        if self.current_check.load(Ordering::SeqCst) != check_id {
            return;
        }
        let result = self
            .transport
            .replace_session_if_verified(session, &verify_url)
            .await;
        let outcome = self.lock_machine().check_finished(check_id, result);
        self.publish(&outcome.status);
        if outcome.close_window {
            let window_is_open = self.lock_machine().window_is_open();
            if window_is_open {
                if let Some(app) = self.app.get() {
                    if let Some(window) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) {
                        self.request_window_close(&window);
                    }
                }
            }
        } else if let Some(next) = outcome.next_check {
            // 대기 중이던 최신 후보로 이어서 확인한다. 이전 결과는 상태 기계가 버렸다.
            self.spawn_check(next.check_id, next.session, next.verify_url);
        }
    }
}

#[async_trait]
impl ClearanceProvider for ClearanceCoordinator {
    /// 엔진 작업이 같은 출처에서 챌린지를 받았을 때 불린다.
    ///
    /// 받은 URL을 상태 기계에 알려 `required`로 만들고(창이 열려 있거나
    /// verifying/checking이면 무시) 메인 창에 이벤트를 보낸다. 이 셸은 자동으로
    /// 세션을 갱신하지 않는다. 사용자가 인증 창에서 마친 뒤 URL을 다시 추가한다.
    async fn provide_clearance(&self, challenged_url: Url) -> ClearanceOutcome {
        let status = self.lock_machine().challenge_received(challenged_url);
        self.publish(&status);
        ClearanceOutcome::Unavailable
    }
}

/// 확보한 창을 앞으로 가져온다. 위치·크기는 건드리지 않는다.
fn focus_clearance_window(window: &WebviewWindow) -> Result<(), EngineError> {
    let result = (|| -> tauri::Result<()> {
        if window.is_minimized().unwrap_or(false) {
            window.unminimize()?;
        }
        window.show()?;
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

    #[test]
    fn the_request_guard_blocks_other_origins_on_the_same_host_port_and_unknown_urls() {
        let site = origin("http://127.0.0.1:48777/");
        assert!(clearance_request_allowed(
            "http://127.0.0.1:48777/articles/9000001",
            &site
        ));
        assert!(clearance_request_allowed(
            "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/x",
            &site
        ));
        // 같은 127.0.0.1이라도 다른 포트는 다른 출처다(브라우저 쿠키는 포트를 구분하지
        // 않으므로 여기서 막지 않으면 쿠키가 실린 요청이 나간다).
        assert!(!clearance_request_allowed(
            "http://127.0.0.1:48778/blocked-302",
            &site
        ));
        assert!(!clearance_request_allowed(
            "http://challenges.cloudflare.com/x",
            &site
        ));
        assert!(!clearance_request_allowed("not a url", &site));
        assert!(!clearance_request_allowed("javascript:alert(1)", &site));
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
            None,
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
    fn close_requests_while_idle_do_not_change_the_clearance_status() {
        // 창이 없는 상태에서 close_requested는 AllowClose다(상태 변화 없음).
        let mut machine = ClearanceMachine::new(url("http://127.0.0.1:48777/"));
        assert_eq!(machine.close_requested(), CloseRequestOutcome::AllowClose);
        assert_eq!(machine.status().revision, 0);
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
