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
//! - 창은 만들기 전에 번호를 등록해 구분한다. 표시 중 창이 닫히거나 파괴되면
//!   `verifying`으로 가지 않고 `clearance_unavailable`로 거부한다. 상태 잠금
//!   안에서는 `hwnd()`처럼 메인 스레드의 응답을 기다리는 Tauri 창 함수를 부르지
//!   않는다.
//! - 쿠키 이름·값과 세션은 로그·오류·상태 어디에도 내보내지 않는다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    ClearanceProvider, ClearanceSession, EngineError, ErrorCode, ReqwestSiteTransport, SiteOrigin,
    Url,
};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, CloseRequestApi, Emitter, EventTarget, Manager, Runtime as TauriRuntime, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::clearance_state::{
    ClearanceMachine, ClearanceStatus, CloseRequest, Instruction, NewWindow, ObservedSession,
    OpenPlan,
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

/// 상태가 `verifying`일 때 자동으로 닫을 수 있는 인증 창 핸들.
trait DestroyableWindow: Send + Sync {
    fn destroy(&self) -> Result<(), String>;
}

impl<R: TauriRuntime> DestroyableWindow for WebviewWindow<R> {
    fn destroy(&self) -> Result<(), String> {
        WebviewWindow::<R>::destroy(self).map_err(|error| error.to_string())
    }
}

/// 열려 있거나 표시 중인 인증 창 하나. 표시 전에는 번호만 있고, 표시가 성공하면
/// 같은 상태 잠금 안에서 핸들을 채운다. 번호와 핸들은 함께 지워진다.
struct RuntimeWindow {
    id: u64,
    handle: Option<Box<dyn DestroyableWindow>>,
}

/// 셸이 공유하는 상태 기계와 실행 중인 작업 핸들.
struct Runtime {
    machine: ClearanceMachine,
    /// 진행 중인(또는 마지막으로 시작한) 확인 작업. 새 확인을 시작하거나 창·닫기
    /// 사건이 확인을 취소할 때 abort한다.
    check_task: Option<tauri::async_runtime::JoinHandle<()>>,
    /// 지금 기계가 열린 창으로 아는 창. 상태 잠금 안에서는 이 번호만 비교한다
    /// (네이티브 창 함수는 메인 스레드 응답을 기다릴 수 있다). 표시에 성공하면
    /// 자동 닫힘에 쓸 핸들을 같은 잠금 안에서 채운다.
    open_window: Option<RuntimeWindow>,
    /// CloseRequested를 받아 쿠키를 읽고 창을 없애는 중인지. 이 동안 새 창 열기는
    /// 이 과정이 끝나기를 기다린다.
    closing: bool,
    /// 다음에 만들 창에 붙일 번호. 창을 만들기 전에 발급한다.
    next_window_id: u64,
    /// 앱 핸들이 붙기 전에 챌린지를 받아 자동 열기가 미뤄졌는지.
    /// `setup`에서 핸들을 붙일 때 한 번 연다.
    auto_open_pending: bool,
}

impl Runtime {
    fn new(site_home: Url) -> Self {
        Self {
            machine: ClearanceMachine::new(site_home),
            check_task: None,
            open_window: None,
            closing: false,
            next_window_id: 0,
            auto_open_pending: false,
        }
    }

    fn cancel_check(&mut self) {
        if let Some(task) = self.check_task.take() {
            task.abort();
        }
    }

    /// 창을 만들기 전에 새 번호를 발급해 등록한다. 페이지 로드·창 이벤트 콜백은
    /// 이 번호를 들고 다니며, 표시 중 도착하는 닫기·파괴 이벤트도 이 번호로
    /// 현재 창을 알아본다.
    fn register_window_for_open(&mut self) -> u64 {
        self.next_window_id += 1;
        let window_id = self.next_window_id;
        self.open_window = Some(RuntimeWindow {
            id: window_id,
            handle: None,
        });
        window_id
    }

    /// 이 번호의 창 등록을 지운다. 다른 창 번호면 건드리지 않는다.
    fn clear_window_registration(&mut self, window_id: u64) {
        if self.is_current_window(window_id) {
            self.open_window = None;
        }
    }

    /// 이벤트 콜백이 들고 온 창 번호가 지금 기계가 아는 창인지.
    fn is_current_window(&self, window_id: u64) -> bool {
        self.open_window
            .as_ref()
            .is_some_and(|window| window.id == window_id)
    }

    /// 표시가 성공한 창을 `verifying`으로 전환하고 같은 상태 잠금 안에서 창 핸들을
    /// 기존 등록에 채운다. `&mut self`를 받으므로 호출자는 상태 잠금을 쥐고 있어야
    /// 한다. 등록이 그 사이 지워졌거나 다른 번호면 상태를 바꾸지 않고 `None`을
    /// 돌려주며, 지워진 등록을 되살리지 않는다.
    fn window_opened(
        &mut self,
        window_id: u64,
        new_window: NewWindow,
        handle: Box<dyn DestroyableWindow>,
    ) -> Option<ClearanceStatus> {
        if !self.is_current_window(window_id) {
            return None;
        }
        let status = self.machine.window_opened(new_window);
        self.open_window
            .as_mut()
            .expect("위에서 현재 창 등록을 확인했다")
            .handle = Some(handle);
        self.cancel_check();
        Some(status)
    }

    /// 닫기 요청을 상태 기계에 넘기고 창 등록을 지운다. 창을 닫기 시작했으면
    /// 진행 중인 확인을 취소한다.
    fn begin_close(&mut self) -> CloseRequest {
        let request = self.machine.close_requested();
        if matches!(request, CloseRequest::HideAndObserve { .. }) {
            self.closing = true;
            self.cancel_check();
        }
        self.open_window = None;
        request
    }
}

/// 인증 창·확인 상태를 소유하는 조정자.
///
/// 기본 런타임은 실제 앱과 같은 `Wry`다. 시험은 `MockRuntime`으로 같은
/// `clearance-changed` 발행 경로를 관찰한다.
///
/// 엔진의 [`ClearanceProvider`]로 주입되고, `get_clearance_status`와
/// `open_clearance_window` 명령도 이 객체를 공유한다.
pub struct ClearanceCoordinator<R: TauriRuntime = tauri::Wry> {
    /// `setup`에서 한 번 붙인다. 테스트에서는 비어 있을 수 있다.
    app: OnceLock<AppHandle<R>>,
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

impl<R: TauriRuntime> ClearanceCoordinator<R> {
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
            runtime: Mutex::new(Runtime::new(site_home)),
            site_origin,
            data_dir,
            transport,
            window_gate: tokio::sync::Mutex::new(()),
            close_done: tokio::sync::Notify::new(),
        }
    }

    /// 실행 중인 앱 핸들을 붙인다. `setup`에서 한 번 호출한다.
    ///
    /// 앱 핸들이 붙기 전에 챌린지를 받아 자동 열기가 미뤄졌으면 이제 한 번 연다.
    pub fn attach_app(self: &Arc<Self>, app: AppHandle<R>) {
        if self.app.set(app).is_err() {
            eprintln!("Clearance: the app handle was attached more than once");
            return;
        }
        let open_now = {
            let mut runtime = self.lock_runtime();
            std::mem::take(&mut runtime.auto_open_pending)
        };
        if open_now {
            self.spawn_auto_open();
        }
    }

    /// 챌린지 때문에 인증 창을 저절로 한 번 연다.
    ///
    /// 열지 못해도 보류는 유지되고 저절로 다시 시도하지 않는다(사용자는 언제든
    /// `open_clearance_window`로 열 수 있다).
    fn spawn_auto_open(self: &Arc<Self>) {
        let coordinator = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            if let Err(error) = coordinator.open_window().await {
                eprintln!("Clearance: could not open the clearance window automatically: {error}");
            }
        });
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

    /// 상태 전이가 실제로 revision을 올렸을 때만 메인 창에 알린다.
    /// 상태 잠금을 쥐지 않은 곳에서 부른다.
    fn publish_if_changed(&self, before_revision: u64, status: &ClearanceStatus) {
        if status.revision != before_revision {
            self.publish(status);
        }
    }

    /// 번호 등록 → 만들기 → 표시 → 상태 반영을 한 곳에서 실행한다. 만들기·표시는
    /// 상태 잠금 밖에서 부르고, 표시가 성공하면 같은 잠금 안에서
    /// [`Runtime::window_opened`]가 창 핸들을 저장하며 `verifying`으로 바꾼다.
    /// 실패하면 등록을 해제해 만든 창을 함께 돌려준다.
    fn open_window_in_order<W, B, S>(
        &self,
        new_window: NewWindow,
        build: B,
        show: S,
    ) -> Result<(u64, W), (EngineError, Option<W>)>
    where
        B: FnOnce(u64) -> Result<W, String>,
        S: FnOnce(&W) -> Result<(), String>,
        W: DestroyableWindow + Clone + 'static,
    {
        let window_id = self.lock_runtime().register_window_for_open();
        let window = match build(window_id) {
            Ok(window) => window,
            Err(reason) => {
                self.lock_runtime().clear_window_registration(window_id);
                return Err((window_build_error(&reason), None));
            }
        };
        let shown = show(&window);
        let (before, outcome) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let outcome = match shown {
                Err(reason) => {
                    runtime.clear_window_registration(window_id);
                    Err(window_show_error(&reason))
                }
                Ok(()) => runtime
                    .window_opened(window_id, new_window, Box::new(window.clone()))
                    .ok_or_else(|| {
                        window_show_error("the clearance window closed before it could be shown")
                    }),
            };
            (before, outcome)
        };
        match outcome {
            Ok(status) => {
                self.publish_if_changed(before, &status);
                Ok((window_id, window))
            }
            Err(error) => Err((error, Some(window))),
        }
    }
}

impl<R: TauriRuntime> ClearanceCoordinator<R> {
    /// 인증 창을 연다. 이미 열려 있으면 위치·크기를 유지한 채 앞으로 가져온다.
    ///
    /// 데이터 폴더를 만들지 못하면 `io_error`(경로 포함), 창을 만들지 못하면
    /// `clearance_unavailable`, 그 밖의 내부 실패는 `internal_error`로 거부한다.
    /// 거부할 때는 상태와 revision을 바꾸지 않는다. `verifying` 전환은 창 생성과
    /// 표시가 성공하고 그 창이 여전히 현재 창일 때만 일어나며, 진행 중이던 확인은
    /// 그때 취소된다.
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
                            self.publish_if_changed(before, &status);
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

        // 번호 등록부터 상태 반영까지 open_window_in_order가 처리한다.
        let build_url = new_window.url.clone();
        let opened = self.open_window_in_order(
            new_window,
            |window_id| {
                let window = self.build_window(&app, &build_url, window_id)?;
                if let Some(position) = app
                    .get_webview_window(MAIN_WINDOW_LABEL)
                    .and_then(|main| clearance_window_placement(&main))
                {
                    if let Err(error) = window.set_position(position) {
                        eprintln!("Clearance: could not position the clearance window: {error}");
                    }
                }
                Ok(window)
            },
            |window| window.show().map_err(|error| error.to_string()),
        );
        let (_, window) = match opened {
            Ok(opened) => opened,
            Err((error, window)) => {
                if let Some(window) = window {
                    discard_unshown_window(&app, &window).await;
                }
                return Err(error);
            }
        };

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

    /// 인증 창 빌더를 만들고 숨긴 창을 만든다. 보여 주는 일과 상태 전이는
    /// `open_window`가 맡는다.
    ///
    /// 페이지에 앱 스크립트나 안내를 주입하지 않는다(초기화 스크립트·eval 없음).
    /// 이동 허용 목록, 새 창 차단, 다운로드 차단, 페이지 로드 콜백만 등록한다.
    fn build_window(
        self: &Arc<Self>,
        app: &AppHandle<R>,
        url: &Url,
        window_id: u64,
    ) -> Result<WebviewWindow<R>, String> {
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
                    coordinator.handle_page_loaded(window, window_id).await;
                });
            }
        });
        let window = builder.build().map_err(|error| error.to_string())?;

        // 닫기 요청과 파괴를 받는다. 콜백은 메인 스레드에서 돌므로 오래 걸리는
        // 일은 하지 않는다.
        let event_coordinator = Arc::clone(self);
        let event_window = window.clone();
        window.on_window_event(move |event| {
            event_coordinator.on_window_event(window_id, &event_window, event)
        });
        Ok(window)
    }

    /// 창 이벤트 콜백. 메인 스레드에서 불리므로 여기서 기다리지 않는다.
    /// 콜백은 창을 만들 때 발급한 번호를 들고 다니며, 상태 잠금 안에서는 번호만
    /// 비교한다.
    fn on_window_event(
        self: &Arc<Self>,
        window_id: u64,
        window: &WebviewWindow<R>,
        event: &WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested { api, .. } => {
                self.on_close_requested(window_id, window, api)
            }
            WindowEvent::Destroyed => self.on_destroyed(window_id),
            _ => {}
        }
    }

    /// 사용자가 창을 닫으려 할 때. 창을 즉시 숨기고, 쿠키·User-Agent를 읽은 뒤
    /// 창을 없애고, 확인은 창이 없는 상태에서 시작한다.
    fn on_close_requested(
        self: &Arc<Self>,
        window_id: u64,
        window: &WebviewWindow<R>,
        api: &CloseRequestApi,
    ) {
        let request = {
            let mut runtime = self.lock_runtime();
            if !runtime.is_current_window(window_id) {
                return;
            }
            runtime.begin_close()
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
    async fn finish_close(self: Arc<Self>, window: WebviewWindow<R>, verify_url: Url) {
        let observation = self.read_observation(&window, verify_url).await;
        let app = window.app_handle().clone();
        // 쿠키·UA를 읽은 뒤 창을 없앤다. 확인은 창이 없는 상태에서 시작한다.
        if let Err(error) = window.destroy() {
            eprintln!("Clearance: could not destroy the clearance window: {error}");
        } else if !wait_until_window_gone(&app).await {
            eprintln!("Clearance: the clearance window did not disappear in time");
        }

        let (before, status) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.finalize_close(observation);
            self.apply_check_instruction(&mut runtime, outcome.instruction);
            (before, outcome.status)
        };
        self.publish_if_changed(before, &status);

        // 닫기 과정이 끝났다. 기다리던 열기 요청을 깨운다.
        self.lock_runtime().closing = false;
        self.close_done.notify_one();
    }
}

impl<R: TauriRuntime> ClearanceCoordinator<R> {
    /// 창이 실제로 사라졌을 때. 닫기 흐름에서 이미 넘긴 창이거나 새 창으로 대체된
    /// 옛 창이면 아무 일도 없다(진행 중인 최종 확인과 새 창을 건드리지 않는다).
    /// 지금 창이 예상 밖으로 파괴됐으면 확인을 취소하고 `verifying`·`checking`을
    /// `required`/`idle`로 되돌린다.
    fn on_destroyed(self: &Arc<Self>, window_id: u64) {
        let (before, status) = {
            let mut runtime = self.lock_runtime();
            if !runtime.is_current_window(window_id) {
                return;
            }
            runtime.open_window = None;
            let before = runtime.machine.status().revision;
            let Some(outcome) = runtime.machine.window_destroyed() else {
                return;
            };
            runtime.cancel_check();
            (before, outcome.status)
        };
        self.publish_if_changed(before, &status);
    }
}

impl<R: TauriRuntime> ClearanceCoordinator<R> {
    /// PageLoad Finished 관찰 처리. 쿠키·UA는 비동기로 읽어 온다.
    async fn handle_page_loaded(self: Arc<Self>, event_window: WebviewWindow<R>, window_id: u64) {
        // 창 열기(창 생성 → window_opened)가 끝날 때까지 기다린다. 초기 페이지
        // 로드가 window_opened보다 먼저 끝나도 관찰을 잃지 않는다.
        let _gate = self.window_gate.lock().await;
        let verify_url = {
            let runtime = self.lock_runtime();
            if !runtime.is_current_window(window_id) {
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
        let (before, status) = {
            let mut runtime = self.lock_runtime();
            if !runtime.is_current_window(window_id) {
                return;
            }
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.page_load_observed(observation);
            self.apply_check_instruction(&mut runtime, outcome.instruction);
            (before, outcome.status)
        };
        self.publish_if_changed(before, &status);
    }

    /// 상태 기계가 돌려준 지시 중 확인 시작을 실행한다. 호출자는 런타임 잠금을
    /// 쥐고 있어야 한다. `CloseWindow` 지시는 자동 닫힘을 다루는 `run_check`가
    /// 따로 처리한다.
    fn apply_check_instruction(
        self: &Arc<Self>,
        runtime: &mut Runtime,
        instruction: Option<Instruction>,
    ) {
        if let Some(Instruction::StartCheck {
            check_id,
            session,
            verify_url,
        }) = instruction
        {
            self.launch_check(runtime, check_id, session, verify_url);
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

    /// 다운로드용 연결로 후보 세션을 확인하고, 상태 잠금 안에서 상태 기계가 그
    /// 결과를 받아들였을 때만 통과한 세션을 설치한다.
    async fn run_check(self: Arc<Self>, check_id: u64, session: ClearanceSession, verify_url: Url) {
        let verified = self.transport.verify_session(session, &verify_url).await;
        let check_result = match &verified {
            Ok(_) => Ok(()),
            Err(error) => Err(error.clone()),
        };
        let (before, status, window_to_close) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.check_finished(check_id, check_result);
            // 취소되었거나 다른 확인으로 대체된 결과는 세션을 바꾸지 않는다.
            // 받아들인 통과 결과만 같은 상태 잠금 안에서 설치한다.
            if outcome.accepted {
                if let Ok(verified) = verified {
                    if let Err(error) = self.transport.install_session(verified) {
                        eprintln!("Clearance: could not install the verified session: {error}");
                    }
                }
            }
            let window = if outcome.instruction == Some(Instruction::CloseWindow) {
                runtime.open_window.take().and_then(|window| window.handle)
            } else {
                None
            };
            (before, outcome.status, window)
        };
        if let Some(window) = window_to_close {
            // 챌린지 때문에 연 창이 통과했다. 이 창만 없앤다.
            if let Err(error) = window.destroy() {
                eprintln!("Clearance: could not close the clearance window: {error}");
            }
        }
        self.publish_if_changed(before, &status);
    }

    /// 쿠키와 WebView2 User-Agent를 읽어 관찰값을 만든다.
    ///
    /// 쿠키가 하나도 없거나 쿠키를 읽지 못하면 `None`이다. User-Agent는
    /// `ICoreWebView2Settings2::UserAgent` 설정값 하나만 읽는다. UA를 읽지 못하면
    /// 빈 UA로 후보를 만든다. 이 후보는 다운로드용 연결 확인에서 걸러지므로 UA
    /// 없이 세션이 저장되는 일은 없다.
    async fn read_observation(
        &self,
        window: &WebviewWindow<R>,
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
impl<R: TauriRuntime> ClearanceProvider for ClearanceCoordinator<R> {
    /// 엔진 작업이 같은 출처에서 챌린지를 받아 새 `Clearance required` 보류를
    /// 걸 때 한 번 불린다.
    ///
    /// 받은 URL을 상태 기계에 알려 `required`(창이 열려 있으면 `verifying`)로
    /// 만들고 메인 창에 이벤트를 보낸다. 거부는 엔진의 `rejected` 보류가 알리므로
    /// `challenge_received`와 같은 상태로 가고, `rejected`이면 인증 창을 저절로
    /// 열지 않는다. 그 밖에는 인증 창을 저절로 한 번 연다. 앱 핸들이 아직 붙지
    /// 않았으면 `attach_app`이 불릴 때 한 번 연다. 열지 못해도 보류는 유지되고
    /// 저절로 다시 시도하지 않는다.
    async fn challenge_received(self: Arc<Self>, challenged_url: Url, rejected: bool) {
        let (before, status, open_automatically) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            let status = runtime.machine.challenge_received(challenged_url);
            let mut open_automatically = false;
            if !rejected {
                if self.app.get().is_some() {
                    open_automatically = true;
                } else {
                    runtime.auto_open_pending = true;
                }
            }
            (before, status, open_automatically)
        };
        self.publish_if_changed(before, &status);
        if open_automatically {
            self.spawn_auto_open();
        }
    }
}

/// 창이 관리자에서 사라질 때까지 잠깐 기다린다. `destroy()`는 이벤트 루프로
/// 메시지를 보내므로 호출 직후에는 아직 등록되어 있을 수 있다.
async fn wait_until_window_gone<R: TauriRuntime>(app: &AppHandle<R>) -> bool {
    let started = std::time::Instant::now();
    while app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_some() {
        if started.elapsed() >= WINDOW_GONE_TIMEOUT {
            return false;
        }
        tokio::time::sleep(WINDOW_GONE_POLL).await;
    }
    true
}

/// 보여 주지 못한 창을 없애고 사라지기를 기다린다. 실패는 기록만 한다.
async fn discard_unshown_window<R: TauriRuntime>(app: &AppHandle<R>, window: &WebviewWindow<R>) {
    if let Err(error) = window.destroy() {
        eprintln!("Clearance: could not destroy the unshown clearance window: {error}");
    } else if !wait_until_window_gone(app).await {
        eprintln!("Clearance: the unshown clearance window did not disappear in time");
    }
}

/// 확보한 창을 앞으로 가져온다. 위치·크기는 건드리지 않고 최소화만 되돌린다.
/// 숨김은 되돌리지 않는다: 숨겨진 창은 닫는 중이므로 열기 요청은 새 창을 기다린다.
fn focus_clearance_window<R: TauriRuntime>(window: &WebviewWindow<R>) -> Result<(), EngineError> {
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

/// 인증 창을 보여 주지 못했을 때의 거부 오류(`clearance_unavailable`).
fn window_show_error(reason: &str) -> EngineError {
    EngineError::new(
        ErrorCode::ClearanceUnavailable,
        format!("Could not show the clearance window: {reason}"),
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

/// `ICoreWebView2Settings2::UserAgent()`를 메인 스레드에서 읽어 oneshot으로 돌려준다.
///
/// 이 함수는 `with_webview` 결과를 기다리므로 반드시 async 작업(메인 스레드가 아닌
/// 곳)에서 불러야 한다.
#[cfg(windows)]
async fn read_settings_user_agent<R: TauriRuntime>(
    window: &WebviewWindow<R>,
) -> Result<String, String> {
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
async fn read_settings_user_agent<R: TauriRuntime>(
    _window: &WebviewWindow<R>,
) -> Result<String, String> {
    Err("WebView2 is only available on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clearance_state::ClearanceState;
    use hentaipaw_engine::{RetryPolicy, SiteRequest, SiteTransport};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tauri::test::{mock_app, MockRuntime};
    use tauri::Listener;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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

    fn open_stub_window(coordinator: &Arc<ClearanceCoordinator>, plan: NewWindow) -> u64 {
        let (window_id, _) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("shown");
        window_id
    }

    #[tokio::test]
    async fn provider_reports_a_challenge_as_required_and_defers_the_auto_open_without_an_app() {
        let coordinator = test_coordinator();
        assert_eq!(coordinator.status().state, ClearanceState::Idle);

        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false)
            .await;

        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
        assert!(status.error.is_none());
        assert!(
            coordinator.lock_runtime().auto_open_pending,
            "앱 핸들이 없으면 자동 열기를 `attach_app` 뒤로 미룬다"
        );

        // 같은 required에서 URL만 바뀌면 revision은 그대로다.
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/viewer?articleId=42"), false)
            .await;
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
    }

    #[tokio::test]
    async fn provider_reports_a_rejected_challenge_as_required_without_auto_open() {
        let coordinator = test_coordinator();
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), true)
            .await;
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
        assert!(
            status.error.is_none(),
            "거부는 hold.rejected로 알리므로 clearance 오류를 함께 내지 않는다"
        );
        assert!(
            !coordinator.lock_runtime().auto_open_pending,
            "rejected 보류는 자동 열기를 예약하지 않는다"
        );
    }

    fn mock_coordinator() -> (
        tauri::App<MockRuntime>,
        Arc<ClearanceCoordinator<MockRuntime>>,
    ) {
        let app = mock_app();
        let site_home = url("http://127.0.0.1:48777/");
        let site_origin = SiteOrigin::from_url(&site_home).expect("origin");
        let transport =
            Arc::new(ReqwestSiteTransport::loopback_only(site_origin.clone()).expect("transport"));
        let coordinator = Arc::new(ClearanceCoordinator::<MockRuntime>::new(
            site_home,
            site_origin,
            std::env::temp_dir().join("hentaipaw-clearance-auto-open-test"),
            transport,
        ));
        (app, coordinator)
    }

    async fn wait_for_automatic_window(
        app: &tauri::App<MockRuntime>,
        coordinator: &Arc<ClearanceCoordinator<MockRuntime>>,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while coordinator.status().state != ClearanceState::Verifying
            || app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_none()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for the automatic clearance window: {:?}",
                coordinator.status()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_challenge_opens_the_clearance_window_automatically_once() {
        let (app, coordinator) = mock_coordinator();
        coordinator.attach_app(app.handle().clone());

        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false)
            .await;
        wait_for_automatic_window(&app, &coordinator).await;
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert_eq!(app.webview_windows().len(), 1);

        // 같은 보류에 두 번째 챌린지가 와도 창은 하나다.
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/viewer?articleId=42"), false)
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            app.webview_windows().len(),
            1,
            "여러 요청이 함께 챌린지를 받아도 인증 창은 하나다"
        );
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
    }

    #[tokio::test]
    async fn a_challenge_before_attach_opens_the_window_when_the_app_attaches() {
        let (app, coordinator) = mock_coordinator();
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false)
            .await;
        assert_eq!(coordinator.status().state, ClearanceState::Required);
        assert!(coordinator.lock_runtime().auto_open_pending);

        coordinator.attach_app(app.handle().clone());
        wait_for_automatic_window(&app, &coordinator).await;
        assert!(!coordinator.lock_runtime().auto_open_pending);
    }

    #[tokio::test]
    async fn a_rejected_challenge_does_not_open_a_window_but_a_manual_window_still_opens() {
        let (app, coordinator) = mock_coordinator();
        coordinator.attach_app(app.handle().clone());
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), true)
            .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_none());
        assert_eq!(coordinator.status().state, ClearanceState::Required);
        assert!(coordinator.status().error.is_none());

        coordinator
            .open_window()
            .await
            .expect("the user can still open the clearance window");
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert!(app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_some());
    }

    #[tokio::test]
    async fn a_window_closed_without_passing_keeps_the_challenge_and_is_not_reopened() {
        let (app, coordinator) = mock_coordinator();
        coordinator.attach_app(app.handle().clone());
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false)
            .await;
        wait_for_automatic_window(&app, &coordinator).await;

        // 쿠키 없이 창이 닫힌 것으로 처리한다(셸은 창을 없애고 이 결과를 반영한다).
        {
            let mut runtime = coordinator.lock_runtime();
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            let outcome = runtime.machine.finalize_close(None);
            runtime.closing = false;
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
        }
        let window = app
            .get_webview_window(CLEARANCE_WINDOW_LABEL)
            .expect("the automatic window is registered");
        window.destroy().expect("the mock window is destroyed");
        let windows_after_close = app.webview_windows().len();
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(coordinator.status().state, ClearanceState::Required);
        assert_eq!(
            app.webview_windows().len(),
            windows_after_close,
            "닫힌 뒤 저절로 다시 열지 않는다"
        );
        assert!(
            !coordinator.lock_runtime().auto_open_pending,
            "닫힘은 자동 열기를 다시 예약하지 않는다"
        );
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

    // -----------------------------------------------------------------
    // 창 번호·표시 실패·확인 취소
    // -----------------------------------------------------------------

    #[test]
    fn a_stale_destroyed_event_does_not_touch_the_new_window() {
        let coordinator = test_coordinator();
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime
                .machine
                .challenge_received(url("http://127.0.0.1:48777/articles/42"));
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let live_id = open_stub_window(&coordinator, plan);
        let stale_id = live_id - 1;

        // 새 창이 열린 뒤 옛 창의 Destroyed가 늦게 도착해도 새 창의 상태를
        // 건드리지 않는다.
        coordinator.on_destroyed(stale_id);
        assert!(coordinator.lock_runtime().is_current_window(live_id));
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);

        coordinator.on_destroyed(live_id);
        assert!(!coordinator.lock_runtime().is_current_window(live_id));
        assert_eq!(coordinator.status().state, ClearanceState::Required);
    }

    #[derive(Clone, Debug)]
    struct TestWindow {
        id: u64,
        destroys: Arc<AtomicUsize>,
    }

    impl TestWindow {
        fn new(id: u64) -> Self {
            Self {
                id,
                destroys: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn destroys(&self) -> usize {
            self.destroys.load(Ordering::SeqCst)
        }
    }

    impl DestroyableWindow for TestWindow {
        fn destroy(&self) -> Result<(), String> {
            self.destroys.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn plan_for_challenge(coordinator: &Arc<ClearanceCoordinator>) -> (NewWindow, ClearanceStatus) {
        let mut runtime = coordinator.lock_runtime();
        runtime
            .machine
            .challenge_received(url("http://127.0.0.1:48777/articles/42"));
        let before = runtime.machine.status();
        let plan = match runtime.machine.begin_open() {
            OpenPlan::Create(window) => window,
            other => panic!("expected Create, got {other:?}"),
        };
        (plan, before)
    }

    #[test]
    fn open_window_in_order_does_not_hold_the_state_lock_while_building_or_showing() {
        let coordinator = test_coordinator();
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let built_id = Cell::new(0);
        let result = coordinator.open_window_in_order(
            plan,
            |window_id| {
                assert!(
                    coordinator.runtime.try_lock().is_ok(),
                    "상태 잠금을 쥔 채 창을 만들면 안 된다"
                );
                built_id.set(window_id);
                Ok(TestWindow::new(window_id))
            },
            |window| {
                assert!(
                    coordinator.runtime.try_lock().is_ok(),
                    "상태 잠금을 쥔 채 창을 표시하면 안 된다"
                );
                assert_eq!(window.id, built_id.get());
                Ok(())
            },
        );

        let (window_id, window) = result.expect("the window opens");
        assert_eq!(window_id, built_id.get());
        assert_eq!(window.id, window_id);
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert!(coordinator.lock_runtime().is_current_window(window_id));
    }

    #[test]
    fn the_window_handle_is_already_stored_when_verifying_is_published() {
        #[derive(Debug, PartialEq, Eq)]
        struct Announcement {
            revision: u64,
            window_id: Option<u64>,
            handle_stored: bool,
        }

        let app = mock_app();
        let site_home = url("http://127.0.0.1:48777/");
        let site_origin = SiteOrigin::from_url(&site_home).expect("출처");
        let transport =
            Arc::new(ReqwestSiteTransport::loopback_only(site_origin.clone()).expect("전송"));
        let coordinator = Arc::new(ClearanceCoordinator::<MockRuntime>::new(
            site_home,
            site_origin,
            std::env::temp_dir().join("hentaipaw-clearance-publish-test"),
            transport,
        ));
        coordinator.attach_app(app.handle().clone());

        // mock 앱의 리스너는 발행 안에서 동기적으로 돌므로, 상태가 verifying으로
        // 나가는 순간의 상태 잠금 안 내용을 타이밍에 기대지 않고 본다.
        let announcements = Arc::new(Mutex::new(Vec::new()));
        let listener_coordinator = Arc::downgrade(&coordinator);
        let listener_announcements = Arc::clone(&announcements);
        let listener_id = app.listen_any(CLEARANCE_CHANGED_EVENT, move |event| {
            let status: ClearanceStatus =
                serde_json::from_str(event.payload()).expect("ClearanceStatus 이벤트 payload");
            if status.state != ClearanceState::Verifying {
                return;
            }
            let coordinator = listener_coordinator
                .upgrade()
                .expect("조정자는 이벤트 리스너보다 오래 산다");
            let runtime = coordinator
                .runtime
                .try_lock()
                .expect("상태 발행은 상태 잠금 밖에서 해야 한다");
            listener_announcements
                .lock()
                .expect("발행 관찰 기록 잠금")
                .push(Announcement {
                    revision: status.revision,
                    window_id: runtime.open_window.as_ref().map(|window| window.id),
                    handle_stored: runtime
                        .open_window
                        .as_ref()
                        .is_some_and(|window| window.handle.is_some()),
                });
        });

        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("Create를 기대했지만 {other:?}가 나왔다"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("창이 열린다");
        assert_eq!(window.id, window_id);

        assert_eq!(
            *announcements.lock().expect("발행 관찰 기록 잠금"),
            vec![Announcement {
                revision: 1,
                window_id: Some(window_id),
                handle_stored: true,
            }],
            "verifying을 발표하는 순간 창 핸들이 이미 같은 상태 잠금 안에서 저장돼 있어야 한다"
        );
        app.unlisten(listener_id);

        coordinator.on_destroyed(window_id);
        let runtime = coordinator.lock_runtime();
        assert!(!runtime.is_current_window(window_id));
        assert_eq!(runtime.machine.status().state, ClearanceState::Idle);
    }

    #[test]
    fn a_show_failure_leaves_state_unchanged_and_uses_clearance_unavailable() {
        let coordinator = test_coordinator();
        let (plan, before) = plan_for_challenge(&coordinator);

        let result = coordinator.open_window_in_order(
            plan.clone(),
            |window_id| Ok(TestWindow::new(window_id)),
            |_| Err("simulated show failure".to_string()),
        );
        let (error, window) = result.expect_err("a show failure must be rejected");
        assert_eq!(error.code, ErrorCode::ClearanceUnavailable);
        assert!(error.path.is_none());
        assert!(
            error
                .message
                .contains("Could not show the clearance window"),
            "{error:?}"
        );
        assert_eq!(window.map(|window| window.id), Some(1));
        assert_eq!(coordinator.status(), before);
        assert!(coordinator.lock_runtime().open_window.is_none());

        // 표시까지 성공했을 때만 verifying으로 전이한다.
        let mut shown = false;
        let result = coordinator.open_window_in_order(
            plan,
            |window_id| Ok(TestWindow::new(window_id)),
            |_| {
                shown = true;
                Ok(())
            },
        );
        let (window_id, window) = result.expect("shown");
        assert!(shown);
        assert_eq!(window.id, window_id);
        assert_eq!(window_id, 2);
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert_eq!(coordinator.status().revision, before.revision + 1);
        assert!(coordinator.lock_runtime().is_current_window(window_id));
    }

    #[test]
    fn a_build_failure_clears_registration_without_showing() {
        let coordinator = test_coordinator();
        let (plan, before) = plan_for_challenge(&coordinator);
        let mut shown = false;
        let result = coordinator.open_window_in_order(
            plan,
            |_window_id: u64| -> Result<TestWindow, String> {
                Err("simulated build failure".to_string())
            },
            |_window: &TestWindow| {
                shown = true;
                Ok(())
            },
        );

        let (error, window) = result.expect_err("a build failure must be rejected");
        assert_eq!(error.code, ErrorCode::ClearanceUnavailable);
        assert!(
            error
                .message
                .contains("Could not open the clearance window"),
            "{error:?}"
        );
        assert!(window.is_none());
        assert!(!shown);
        assert_eq!(coordinator.status(), before);
        assert!(coordinator.lock_runtime().open_window.is_none());
    }

    #[test]
    fn a_window_closed_while_showing_is_rejected_and_registration_is_cleared() {
        let coordinator = test_coordinator();
        let (plan, before) = plan_for_challenge(&coordinator);
        let result = coordinator.open_window_in_order(
            plan,
            |window_id| Ok(TestWindow::new(window_id)),
            |window| {
                let mut runtime = coordinator.lock_runtime();
                assert_eq!(runtime.begin_close(), CloseRequest::Allow);
                assert!(!runtime.is_current_window(window.id));
                Ok(())
            },
        );

        let (error, window) = result.expect_err("a window closed while showing must be rejected");
        assert_eq!(error.code, ErrorCode::ClearanceUnavailable);
        assert_eq!(window.map(|window| window.id), Some(1));
        assert_eq!(coordinator.status(), before);
        assert!(coordinator.lock_runtime().open_window.is_none());
    }

    #[test]
    fn a_window_destroyed_while_showing_is_rejected_and_registration_is_cleared() {
        let coordinator = test_coordinator();
        let (plan, before) = plan_for_challenge(&coordinator);
        let result = coordinator.open_window_in_order(
            plan,
            |window_id| Ok(TestWindow::new(window_id)),
            |window| {
                coordinator.on_destroyed(window.id);
                assert!(!coordinator.lock_runtime().is_current_window(window.id));
                Ok(())
            },
        );

        let (error, window) =
            result.expect_err("a window destroyed while showing must be rejected");
        assert_eq!(error.code, ErrorCode::ClearanceUnavailable);
        assert_eq!(window.map(|window| window.id), Some(1));
        assert_eq!(coordinator.status(), before);
        assert!(coordinator.lock_runtime().open_window.is_none());
    }

    const CANCELLATION_UA: &str = "Mozilla/5.0 WebView2 Cancellation Test";

    #[derive(Default)]
    struct CancellationProbe {
        events: Mutex<Vec<(&'static str, &'static str)>>,
        paths: Mutex<Vec<String>>,
    }

    impl CancellationProbe {
        fn record(&self, kind: &'static str, label: &'static str) {
            self.events.lock().expect("probe lock").push((kind, label));
        }

        fn record_path(&self, path: &str) {
            self.paths
                .lock()
                .expect("paths lock")
                .push(path.to_string());
        }

        fn paths(&self) -> Vec<String> {
            self.paths.lock().expect("paths lock").clone()
        }

        fn has(&self, kind: &str, label: &str) -> bool {
            self.events
                .lock()
                .expect("probe lock")
                .iter()
                .any(|(event_kind, event_label)| *event_kind == kind && *event_label == label)
        }

        fn count(&self, kind: &str, label: &str) -> usize {
            self.events
                .lock()
                .expect("probe lock")
                .iter()
                .filter(|(event_kind, event_label)| *event_kind == kind && *event_label == label)
                .count()
        }

        fn snapshot(&self) -> Vec<(&'static str, &'static str)> {
            self.events.lock().expect("probe lock").clone()
        }
    }

    struct CancellationServer {
        origin: Url,
        probe: Arc<CancellationProbe>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for CancellationServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// 확인 요청을 받은 뒤 응답하지 않고 기다리는 로컬 서버. 클라이언트가 요청을
    /// 끊으면 연결이 닫혀 `cancelled`, 그대로 살아 있으면 250ms 뒤 `answered`를
    /// 기록한다. 쿠키 값으로 어느 확인의 요청인지 구분하고 요청 경로도 기록한다.
    async fn start_cancellation_server() -> CancellationServer {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cancellation server");
        let address = listener.local_addr().expect("server address");
        let origin =
            Url::parse(&format!("http://127.0.0.1:{}/", address.port())).expect("server origin");
        let probe = Arc::new(CancellationProbe::default());
        let accept_probe = Arc::clone(&probe);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let probe = Arc::clone(&accept_probe);
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => {
                                buffer.extend_from_slice(&chunk[..read]);
                                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let request_line = String::from_utf8_lossy(&buffer);
                    let path = request_line
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or_default()
                        .to_string();
                    probe.record_path(&path);
                    let head = String::from_utf8_lossy(&buffer).to_ascii_lowercase();
                    let label = if head.contains("cf_clearance=old") {
                        "old"
                    } else if head.contains("cf_clearance=new") {
                        "new"
                    } else {
                        "other"
                    };
                    probe.record("started", label);

                    let mut byte = [0u8; 1];
                    match tokio::time::timeout(Duration::from_millis(250), stream.read(&mut byte))
                        .await
                    {
                        Ok(Ok(0)) | Ok(Err(_)) => probe.record("cancelled", label),
                        Ok(Ok(_)) => probe.record("still_open", label),
                        Err(_) => {
                            probe.record("answered", label);
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                                )
                                .await;
                            let _ = stream.flush().await;
                        }
                    }
                });
            }
        });
        CancellationServer {
            origin,
            probe,
            task,
        }
    }

    fn cancellation_coordinator(origin: &Url) -> Arc<ClearanceCoordinator> {
        let site_origin = SiteOrigin::from_url(origin).expect("site origin");
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                site_origin.clone(),
                Duration::from_secs(2),
                RetryPolicy::default(),
            )
            .expect("transport"),
        );
        Arc::new(ClearanceCoordinator::new(
            origin.clone(),
            site_origin,
            std::env::temp_dir().join("hentaipaw-clearance-cancel-test"),
            transport,
        ))
    }

    async fn wait_for_event(probe: &CancellationProbe, kind: &str, label: &str) {
        let started = std::time::Instant::now();
        while !probe.has(kind, label) {
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "timed out waiting for {kind:?} {label:?}: {:?}",
                probe.snapshot()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn cancellation_session(cookie: &str) -> ClearanceSession {
        ClearanceSession::new([("cf_clearance", cookie)], CANCELLATION_UA)
    }

    fn cancellation_observation() -> ObservedSession {
        ObservedSession::from_cookies(
            &[("cf_clearance".to_string(), "old".to_string())],
            CANCELLATION_UA,
        )
        .expect("observation")
    }

    async fn wait_for_ready(coordinator: &Arc<ClearanceCoordinator>, probe: &CancellationProbe) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while coordinator.status().state != ClearanceState::Ready {
            assert!(
                std::time::Instant::now() < deadline,
                "verification must finish: {:?}",
                probe.snapshot()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_new_check_aborts_the_previous_verification_request() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let verify_url = server.origin.join("verify").expect("verify URL");
        {
            let mut runtime = coordinator.lock_runtime();
            coordinator.launch_check(
                &mut runtime,
                1,
                cancellation_session("old"),
                verify_url.clone(),
            );
        }
        wait_for_event(&server.probe, "started", "old").await;

        {
            let mut runtime = coordinator.lock_runtime();
            coordinator.launch_check(&mut runtime, 2, cancellation_session("new"), verify_url);
        }
        wait_for_event(&server.probe, "started", "new").await;
        wait_for_event(&server.probe, "cancelled", "old").await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !server.probe.has("answered", "old"),
            "취소된 확인의 요청은 응답을 받지 않아야 한다: {:?}",
            server.probe.snapshot()
        );

        coordinator.lock_runtime().cancel_check();
    }

    #[tokio::test]
    async fn closing_the_window_aborts_the_running_verification_request() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let verify_url = server.origin.join("verify").expect("verify URL");
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(verify_url.clone());
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let window_id = open_stub_window(&coordinator, plan);
        assert_eq!(window_id, 1);
        {
            let mut runtime = coordinator.lock_runtime();
            coordinator.launch_check(
                &mut runtime,
                1,
                cancellation_session("old"),
                verify_url.clone(),
            );
        }
        wait_for_event(&server.probe, "started", "old").await;

        {
            let mut runtime = coordinator.lock_runtime();
            assert_eq!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve {
                    verify_url: verify_url.clone()
                }
            );
            assert!(runtime.closing);
            assert!(!runtime.is_current_window(1));
        }
        wait_for_event(&server.probe, "cancelled", "old").await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !server.probe.has("answered", "old"),
            "닫기로 취소된 확인의 요청은 응답을 받지 않아야 한다: {:?}",
            server.probe.snapshot()
        );
    }

    #[tokio::test]
    async fn opening_a_new_window_aborts_the_previous_verification_request() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let verify_url = server.origin.join("verify").expect("verify URL");
        let observation = ObservedSession::from_cookies(
            &[("cf_clearance".to_string(), "old".to_string())],
            CANCELLATION_UA,
        )
        .expect("observation");
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(verify_url.clone());
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let _ = open_stub_window(&coordinator, plan);
        {
            let mut runtime = coordinator.lock_runtime();
            let _ = runtime.begin_close();
            let outcome = runtime.machine.finalize_close(Some(observation));
            runtime.closing = false;
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
        }
        wait_for_event(&server.probe, "started", "old").await;

        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let new_window_id = open_stub_window(&coordinator, plan);
        {
            let runtime = coordinator.lock_runtime();
            assert_eq!(runtime.machine.status().state, ClearanceState::Verifying);
            assert!(runtime.is_current_window(new_window_id));
            assert_eq!(new_window_id, 2);
        }
        wait_for_event(&server.probe, "cancelled", "old").await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !server.probe.has("answered", "old"),
            "새 창으로 대체된 확인의 요청은 응답을 받지 않아야 한다: {:?}",
            server.probe.snapshot()
        );
    }

    #[tokio::test]
    async fn a_failed_show_does_not_abort_the_running_verification_request() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let verify_url = server.origin.join("verify").expect("verify URL");
        let observation = cancellation_observation();
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(verify_url.clone());
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let _ = open_stub_window(&coordinator, plan);
        let (before, next) = {
            let mut runtime = coordinator.lock_runtime();
            let _ = runtime.begin_close();
            let outcome = runtime.machine.finalize_close(Some(observation));
            runtime.closing = false;
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            let before = runtime.machine.status();
            let next = match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            };
            (before, next)
        };
        let shown = coordinator.open_window_in_order(
            next,
            |window_id| Ok(TestWindow::new(window_id)),
            |_| Err("simulated show failure".to_string()),
        );
        assert!(shown.is_err());
        {
            let runtime = coordinator.lock_runtime();
            assert_eq!(
                runtime.machine.status(),
                before,
                "표시 실패는 상태와 revision을 바꾸지 않는다"
            );
            assert!(runtime.open_window.is_none());
            assert!(
                runtime.check_task.is_some(),
                "표시 실패는 진행 중 확인을 취소하지 않는다"
            );
        }

        // 취소되지 않았으므로 요청은 살아 남아 응답을 받는다.
        wait_for_event(&server.probe, "answered", "old").await;
        assert!(!server.probe.has("cancelled", "old"));
        coordinator.lock_runtime().cancel_check();
    }

    #[tokio::test]
    async fn a_stale_verification_result_does_not_replace_the_installed_session() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let verify_url = server.origin.join("verify").expect("verify URL");

        // 먼저 통과한 세션을 설치해 둔다.
        let verified = coordinator
            .transport
            .verify_session(cancellation_session("old"), &verify_url)
            .await
            .expect("the old session verifies");
        coordinator
            .transport
            .install_session(verified)
            .expect("verified session installs on its own transport");
        assert_eq!(server.probe.count("started", "old"), 1);

        // 활성 확인이 아닌 번호(취소되었거나 다른 확인으로 대체된 확인)로 후보의
        // 통과 결과가 늦게 도착한다. 확인 요청은 실제로 나가 200을 받지만,
        // 상태 기계가 받아들이지 않았으므로 세션을 설치하면 안 된다.
        Arc::clone(&coordinator)
            .run_check(77, cancellation_session("new"), verify_url)
            .await;
        assert_eq!(server.probe.count("started", "new"), 1);
        assert_eq!(server.probe.count("answered", "new"), 1);

        let document = coordinator
            .transport
            .fetch(SiteRequest::document(
                server.origin.join("doc").expect("doc URL"),
            ))
            .await
            .result
            .expect("document fetch with the old session");
        assert_eq!(document.bytes, b"ok");
        assert_eq!(
            server.probe.count("started", "old"),
            2,
            "다운로드 요청은 이전에 통과한 세션(old)을 써야 한다"
        );
        assert_eq!(
            server.probe.count("started", "new"),
            1,
            "늦은 통과 결과(new)는 세션을 바꾸지 않았다"
        );
    }

    #[tokio::test]
    async fn a_challenge_window_page_load_check_through_apply_instruction_auto_closes_once() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let challenge_url = server.origin.join("articles/42").expect("challenge URL");
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(challenge_url.clone());
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the challenge window opens");
        assert_eq!(window.destroys(), 0);

        let status = {
            let mut runtime = coordinator.lock_runtime();
            let outcome = runtime
                .machine
                .page_load_observed(cancellation_observation());
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            outcome.status
        };
        assert_eq!(status.state, ClearanceState::Checking);
        wait_for_ready(&coordinator, &server.probe).await;
        assert_eq!(
            coordinator.transport.session_generation(),
            1,
            "통과한 확인은 새 세션을 설치해 세션 세대를 올린다"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while window.destroys() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "자동 닫기는 저장한 창을 없애야 한다"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            window.destroys(),
            1,
            "자동 닫기는 저장한 창을 정확히 한 번만 없애야 한다"
        );
        assert_eq!(
            server.probe.paths(),
            vec!["/articles/42".to_string()],
            "상태 기계 지시는 기록한 챌린지 URL로 확인해야 한다"
        );
        let runtime = coordinator.lock_runtime();
        assert!(runtime.open_window.is_none());
        assert!(!runtime.is_current_window(window_id));
    }

    #[tokio::test]
    async fn a_manual_window_page_load_check_through_apply_instruction_keeps_the_window() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        assert_eq!(plan.url, server.origin);
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the manual window opens");

        let status = {
            let mut runtime = coordinator.lock_runtime();
            let outcome = runtime
                .machine
                .page_load_observed(cancellation_observation());
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            outcome.status
        };
        assert_eq!(status.state, ClearanceState::Checking);
        wait_for_ready(&coordinator, &server.probe).await;
        assert_eq!(
            server.probe.paths(),
            vec!["/".to_string()],
            "상태 기계 지시는 사이트 첫 화면으로 확인해야 한다"
        );
        assert_eq!(window.destroys(), 0, "직접 연 창은 열린 채로 남아야 한다");
        let runtime = coordinator.lock_runtime();
        assert!(runtime.is_current_window(window_id));
        assert!(runtime
            .open_window
            .as_ref()
            .is_some_and(|window| window.handle.is_some()));
    }

    async fn final_check_path(challenge: bool) -> Vec<String> {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            if challenge {
                runtime
                    .machine
                    .challenge_received(server.origin.join("articles/42").expect("challenge URL"));
            }
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let _ = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the window opens");
        let status = {
            let mut runtime = coordinator.lock_runtime();
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            let outcome = runtime
                .machine
                .finalize_close(Some(cancellation_observation()));
            runtime.closing = false;
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            outcome.status
        };
        assert_eq!(status.state, ClearanceState::Checking);
        wait_for_ready(&coordinator, &server.probe).await;
        server.probe.paths()
    }

    #[tokio::test]
    async fn final_checks_through_apply_instruction_use_the_challenge_url_and_home() {
        assert_eq!(
            final_check_path(true).await,
            vec!["/articles/42".to_string()],
            "닫을 때의 최종 확인은 기록한 챌린지 URL을 써야 한다"
        );
        assert_eq!(
            final_check_path(false).await,
            vec!["/".to_string()],
            "챌린지가 없을 때 닫을 때의 최종 확인은 사이트 첫 화면을 써야 한다"
        );
    }

    #[tokio::test]
    async fn a_challenge_recorded_while_the_first_screen_check_runs_does_not_add_a_request() {
        let server = start_cancellation_server().await;
        let coordinator = cancellation_coordinator(&server.origin);
        let challenge_url = server.origin.join("articles/42").expect("challenge URL");
        let observation = ObservedSession::from_cookies(
            &[("cf_clearance".to_string(), "old".to_string())],
            CANCELLATION_UA,
        )
        .expect("observation");

        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (_, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the manual window opens");
        {
            let mut runtime = coordinator.lock_runtime();
            let outcome = runtime.machine.page_load_observed(observation);
            let before = runtime.machine.status();
            assert_eq!(before.state, ClearanceState::Checking);
            assert_eq!(
                runtime.machine.challenge_received(challenge_url.clone()),
                before
            );
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
        }
        wait_for_ready(&coordinator, &server.probe).await;

        // 통과한 확인은 홈 한 번뿐이고, 확인 중 기록한 URL로 추가 요청을 보내지 않는다.
        assert_eq!(server.probe.paths(), vec!["/".to_string()]);
        assert_eq!(server.probe.count("started", "old"), 1);
        assert_eq!(window.destroys(), 0);

        // 통과한 세션을 설치했으므로 다운로드가 그 쿠키를 쓴다.
        let document = coordinator
            .transport
            .fetch(SiteRequest::document(
                server.origin.join("doc").expect("doc URL"),
            ))
            .await
            .result
            .expect("document fetch with the verified session");
        assert_eq!(document.bytes, b"ok");
        assert_eq!(
            server.probe.paths(),
            vec!["/".to_string(), "/doc".to_string()]
        );
        assert_eq!(server.probe.count("started", "old"), 2);
    }
}
