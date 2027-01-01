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

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    is_loopback_host, ClearanceProvider, ClearanceSession, EngineError, ErrorCode, ProxyKind,
    ProxyRoute, ReqwestSiteTransport, SiteOrigin, TransportError, Url,
};
use sha2::{Digest, Sha256};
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

/// wry 0.58.2가 `additional_browser_args`를 주지 않을 때 넣는 기본 인자.
/// `WebViewAttributes`의 `autoplay` 기본값이 참이고 Tauri가 이를 바꾸지 않으므로
/// autoplay 정책도 함께 들어간다. 추가 인자를 줄 때는 이 기본값을 그대로 유지한다.
const WRY_DEFAULT_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

/// 시험용 주소에서 인증 창의 모든 HTTP(S)·WebSocket 요청을 막는 로컬 블랙홀
/// 프록시. Chromium 기본 암시적 우회 규칙은 localhost뿐 아니라 link-local과
/// unspecified IP도 직접 연결하므로 `<-loopback>`으로 암시적 규칙을 빼되 시험용
/// loopback만 명시적으로 우회시킨다. 그 밖의 호스트 이름과 모든 IP 리터럴은 이
/// 닫힌 loopback 포트로 가므로 외부로 나가지 않는다.
const LOOPBACK_ONLY_BROWSER_ARGS: &str =
    "--proxy-server=http://127.0.0.1:9 --proxy-bypass-list=<-loopback>;localhost;127.0.0.0/8;[::1]";

/// 인증 창에 넘기는 WebView2 추가 인자를 경로 하나로 정한다.
///
/// wry의 기본 인자를 유지하고, 프록시 경로면 `--proxy-server`를, 직접 경로면
/// `--no-proxy-server`를 덧붙인다. 프록시 주소는 이미 검사된 `ProxyRoute`에서만
/// 나오며 포트는 항상 적는다. 시험용 주소일 때는 하위 리소스까지 loopback 밖으로
/// 나가지 않도록 로컬 블랙홀 프록시로 고정한다.
fn clearance_browser_args(route: &ProxyRoute, site_origin: &SiteOrigin) -> String {
    if is_loopback_host(&site_origin.root_url()) {
        return format!("{WRY_DEFAULT_BROWSER_ARGS} {LOOPBACK_ONLY_BROWSER_ARGS}");
    }
    let route_arg = match route {
        ProxyRoute::Direct => "--no-proxy-server".to_string(),
        ProxyRoute::Proxy(endpoint) => {
            let scheme = match endpoint.kind {
                ProxyKind::Http => "http",
                ProxyKind::Socks4 => "socks4",
                ProxyKind::Socks5 => "socks5",
            };
            format!(
                "--proxy-server={scheme}://{}:{}",
                endpoint.host, endpoint.port
            )
        }
    };
    format!("{WRY_DEFAULT_BROWSER_ARGS} {route_arg}")
}

/// 프로필 폴더 이름을 만드는 경로 키. 앱을 업데이트해도 바뀌지 않는 고정 형식이다.
fn clearance_profile_key(route: &ProxyRoute) -> String {
    match route {
        ProxyRoute::Direct => "v1|direct".to_string(),
        ProxyRoute::Proxy(endpoint) => {
            let kind = match endpoint.kind {
                ProxyKind::Http => "http",
                ProxyKind::Socks4 => "socks4",
                ProxyKind::Socks5 => "socks5",
            };
            format!("v1|proxy|{kind}|{}|{}", endpoint.host, endpoint.port)
        }
    }
}

/// 경로마다 다른 인증 프로필 폴더. 이름은 경로 키의 SHA-256 앞 16바이트라
/// 프록시 주소를 드러내지 않고, 같은 경로면 재시작 뒤에도 같은 폴더다.
pub(crate) fn clearance_profile_dir(clearance_root: &Path, route: &ProxyRoute) -> PathBuf {
    let digest = Sha256::digest(clearance_profile_key(route).as_bytes());
    let mut name = String::with_capacity(2 + 32);
    name.push_str("p-");
    for byte in &digest[..16] {
        write!(&mut name, "{byte:02x}").expect("writing to a String cannot fail");
    }
    clearance_root.join(name)
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// 폴더는 표준 재귀 삭제로 지운다. `remove_dir_all`은 안쪽의 링크·정션을
/// 따라가지 않고 링크 자체만 지운다. 지우지 못한 항목은 오류로 돌려준다.
fn remove_clearance_entry(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() || is_reparse_point(&metadata) {
        std::fs::remove_dir_all(path).or_else(|error| {
            // 파일 링크처럼 디렉터리로 지울 수 없는 재파스 포인트는 링크만 지운다.
            std::fs::remove_file(path).map_err(|_| error)
        })
    } else {
        std::fs::remove_file(path)
    }
}

fn is_clearance_profile_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(hash) = name.strip_prefix("p-") else {
        return false;
    };
    hash.len() == 32
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_webview2_data_directory(metadata: &std::fs::Metadata) -> bool {
    metadata.is_dir() || is_reparse_point(metadata)
}

/// 디스크를 조회하지 않고 비교하기 위한 대소문자 무시 경로 키.
///
/// [`std::path::absolute`]가 `.`과 `..`, 구간 끝의 점과 공백을 정리하며,
/// Windows에서는 구분자도 맞춘다. Windows 확장 길이 접두사(`\\?\`)가 붙은
/// 드라이브·UNC 표기도 접두사가 없는 표기와 같은 경로로 본다. 저장된 경로는
/// 존재 여부를 확인하지 않는다.
fn clearance_path_key(path: &Path) -> String {
    #[cfg(windows)]
    let raw = strip_windows_verbatim_prefix(&path.to_string_lossy().replace('/', "\\"));
    #[cfg(not(windows))]
    let raw = path.to_string_lossy();
    let raw: &str = raw.as_ref();
    let normalized = std::path::absolute(Path::new(raw)).unwrap_or_else(|_| PathBuf::from(raw));
    normalized.to_string_lossy().to_uppercase()
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: &str) -> String {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.to_string();
    };
    let bytes = rest.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return rest.to_string();
    }
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return format!(r"\\{unc}");
    }
    path.to_string()
}

/// `protected_paths` 중 하나가 `target`과 같거나 그 하위 경로인지 본다.
fn clearance_path_is_protected(target: &Path, protected_paths: &[PathBuf]) -> bool {
    let target_key = clearance_path_key(target);
    let target_key = Path::new(&target_key);
    protected_paths.iter().any(|protected| {
        let protected_key = clearance_path_key(protected);
        Path::new(&protected_key).starts_with(target_key)
    })
}

/// 앱이 만든 경로별 프로필 폴더 안에서는 WebView2가 만든 `EBWebView` 데이터만
/// 지운다. 그 밖의 사용자 파일·폴더가 남아 있으면 프로필 폴더도 그대로 둔다.
/// WebView2 데이터를 지운 뒤 폴더가 비어 있으면 앱이 만든 빈 폴더이므로 지운다.
fn cleanup_profile_dir(profile_dir: &Path, protected_paths: &[PathBuf]) {
    let webview_data = profile_dir.join("EBWebView");
    if clearance_path_is_protected(&webview_data, protected_paths) {
        return;
    }
    match std::fs::symlink_metadata(&webview_data) {
        Ok(metadata) => {
            if !is_webview2_data_directory(&metadata) {
                // WebView2 데이터가 아닌 같은 이름의 파일은 건드리지 않는다.
                return;
            }
            if let Err(error) = remove_clearance_entry(&webview_data) {
                eprintln!("Clearance: could not remove WebView2 data: {error}");
                return;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            eprintln!("Clearance: could not inspect WebView2 data: {error}");
            return;
        }
    }
    // 남은 사용자 파일·폴더가 있으면 remove_dir가 실패해 그대로 남는다.
    let _ = std::fs::remove_dir(profile_dir);
}

/// `clearance` 바로 아래에서 앱이 만든 인증 프로필의 WebView2 데이터만 지운다.
/// 현재 경로의 프로필 폴더는 어떤 항목도 건드리지 않는다. 경로별 프로필 폴더
/// (`p-` + 소문자 16진수 32자리)와 이전 버전이 `clearance` 바로 아래에 만든
/// `EBWebView`만 대상으로 하며, 이름이 비슷한 다른 파일·폴더와 사용자 데이터는
/// 그대로 둔다. 지울 수 없는 항목은 건너뛰고 앱 시작을 막지 않으며 다음 시작 때
/// 다시 시도한다. `clearance` 자체가 다른 곳을 가리키는 링크·정션이면 아무것도
/// 지우지 않는다. `protected_paths`의 경로가 지우려는 `EBWebView` 폴더와 같거나
/// 그 안에 있으면 그 폴더를 지우지 않고 그대로 둔다. `None`은 보호 경로를
/// 판단할 수 없다는 뜻이므로 아무것도 지우지 않는다.
pub(crate) fn cleanup_unused_clearance_profiles(
    clearance_root: &Path,
    current_profile: &Path,
    protected_paths: Option<&[PathBuf]>,
) {
    let Some(protected_paths) = protected_paths else {
        return;
    };
    let Ok(metadata) = std::fs::symlink_metadata(clearance_root) else {
        return;
    };
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return;
    }
    let current_name = current_profile.file_name();
    let Ok(entries) = std::fs::read_dir(clearance_root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if Some(name.as_os_str()) == current_name {
            continue;
        }
        let path = entry.path();
        if name.to_str() == Some("EBWebView") {
            if clearance_path_is_protected(&path, protected_paths) {
                continue;
            }
            if let Ok(entry_metadata) = std::fs::symlink_metadata(&path) {
                if is_webview2_data_directory(&entry_metadata) {
                    if let Err(error) = remove_clearance_entry(&path) {
                        eprintln!("Clearance: could not remove legacy WebView2 data: {error}");
                    }
                }
            }
            continue;
        }
        if !is_clearance_profile_name(&name) {
            continue;
        }
        let Ok(entry_metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point(&entry_metadata) {
            if let Err(error) = remove_clearance_entry(&path) {
                eprintln!("Clearance: could not remove an unused clearance profile link: {error}");
            }
        } else if entry_metadata.is_dir() {
            cleanup_profile_dir(&path, protected_paths);
        }
    }
}

/// 인증 창의 이동 허용 목록.
///
/// 설정된 사이트 출처(스킴·호스트·포트가 모두 같아야 함)와, 시험용 주소가 아닐
/// 때만 `https://challenges.cloudflare.com`을 허용한다. 시험용 주소
/// (`HENTAIPAW_SITE_BASE_URL`)는 loopback 출처이므로 그때는 사이트 출처 밖으로
/// 나가지 않는다. 그 밖의 주소, 하위 도메인, 다른 포트, http로 내려간 챌린지
/// 주소는 모두 막는다.
pub fn is_allowed_clearance_navigation(candidate: &Url, site_origin: &SiteOrigin) -> bool {
    if site_origin.matches(candidate) {
        return true;
    }
    if is_loopback_host(&site_origin.root_url()) {
        return false;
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
    /// 셸이 마지막으로 맞춘 전송의 경로 세대.
    route_generation: u64,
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
    /// 지금 닫기 흐름의 소유 번호. 경로 전환이나 새 닫기가 이전 흐름의 마무리를
    /// 무효로 만든다.
    closing_owner: Option<u64>,
    next_close_id: u64,
    /// 다음에 만들 창에 붙일 번호. 창을 만들기 전에 발급한다.
    next_window_id: u64,
    /// 창 번호별로 그 창을 만든 경로 세대. 창이 실제로 사라지거나 만들기에
    /// 실패할 때까지 남겨, 현재 경로보다 앞선 세대의 창이 모두 사라졌는지 본다.
    tracked_windows: HashMap<u64, u64>,
    /// 앱 핸들이 붙기 전에 받은 챌린지로 미뤄 둔 자동 열기의 경로 세대.
    /// `setup`에서 핸들을 붙일 때 이 세대가 아직 현재일 때만 한 번 연다.
    auto_open_generation: Option<u64>,
}

impl Runtime {
    fn new(site_home: Url) -> Self {
        Self {
            machine: ClearanceMachine::new(site_home),
            route_generation: 0,
            check_task: None,
            open_window: None,
            closing: false,
            closing_owner: None,
            next_close_id: 0,
            next_window_id: 0,
            tracked_windows: HashMap::new(),
            auto_open_generation: None,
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
    fn register_window_for_open(&mut self, route_generation: u64) -> u64 {
        self.next_window_id += 1;
        let window_id = self.next_window_id;
        self.open_window = Some(RuntimeWindow {
            id: window_id,
            handle: None,
        });
        self.tracked_windows.insert(window_id, route_generation);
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
            self.next_close_id += 1;
            self.closing_owner = Some(self.next_close_id);
            self.cancel_check();
        }
        self.open_window = None;
        request
    }

    /// 경로가 바뀌었을 때 이전 경로의 셸 상태를 버린다. 열려 있던 창 핸들은
    /// 잠금 밖에서 없애도록 돌려준다.
    fn advance_route(&mut self, generation: u64) -> Option<Box<dyn DestroyableWindow>> {
        self.route_generation = generation;
        self.machine.reset_for_route();
        self.cancel_check();
        if self.closing {
            self.closing = false;
            self.closing_owner = None;
        }
        self.auto_open_generation = None;
        self.open_window.take().and_then(|window| window.handle)
    }
}

/// 창 열기 시도의 실패. 경로가 바뀌어 창을 버려야 하는 경우와
/// 그 밖의 계약 오류를 구분한다.
enum OpenWindowFailure<W> {
    Engine(EngineError, Option<W>),
    RouteChanged(Option<W>),
}

/// 창 열기 요청의 종류. 자동 열기는 예약한 챌린지의 경로 세대를 따른다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenIntent {
    Manual,
    Auto(u64),
}

/// [`ClearanceCoordinator::sync_route_locked`]의 결과.
struct RouteSync {
    before: u64,
    status: ClearanceStatus,
    window_to_destroy: Option<Box<dyn DestroyableWindow>>,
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
    site_home: Url,
    site_origin: SiteOrigin,
    /// 인증 창 전용 WebView2 user-data 디렉터리(`<data root>\clearance`).
    data_dir: PathBuf,
    /// 다운로드용 연결을 확인하는 데 쓰는 전송. 엔진과 같은 객체다.
    transport: Arc<ReqwestSiteTransport>,
    /// 창 생성·열기와 페이지 로드 관찰을 한 번에 하나만 실행한다(더블클릭에도 창 하나).
    window_gate: tokio::sync::Mutex<()>,
    /// 닫기 처리(창 제거·최종 상태 반영)가 끝났음을 기다리는 열기 요청에 알린다.
    close_done: tokio::sync::Notify,
    /// 경로 세대가 바뀔 때마다 새 값을 보낸다. 닫기 중 관찰을 중단하는 데 쓴다.
    route_generation_tx: tokio::sync::watch::Sender<u64>,
    /// 추적 중인 창이 제거될 때마다 알린다. 창이 사라지기를 기다리는 작업이
    /// 잠금 밖에서 깨어나 다시 확인하는 데 쓴다.
    window_changes: tokio::sync::watch::Sender<()>,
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
            runtime: Mutex::new(Runtime::new(site_home.clone())),
            site_home,
            site_origin,
            data_dir,
            transport,
            window_gate: tokio::sync::Mutex::new(()),
            close_done: tokio::sync::Notify::new(),
            route_generation_tx: tokio::sync::watch::channel(0).0,
            window_changes: tokio::sync::watch::channel(()).0,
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
        let open_generation = self.sync_route_and_apply(|runtime| {
            runtime
                .auto_open_generation
                .take()
                .filter(|generation| *generation == runtime.route_generation)
        });
        if let Some(generation) = open_generation {
            self.spawn_auto_open(generation);
        }
        self.spawn_proxy_watcher();
    }

    /// 챌린지 때문에 인증 창을 저절로 한 번 연다.
    ///
    /// 열지 못해도 보류는 유지되고 저절로 다시 시도하지 않는다(사용자는 언제든
    /// `open_clearance_window`로 열 수 있다).
    fn spawn_auto_open(self: &Arc<Self>, route_generation: u64) {
        let coordinator = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            if let Err(error) = coordinator
                .open_window_for(OpenIntent::Auto(route_generation))
                .await
            {
                eprintln!("Clearance: could not open the clearance window automatically: {error}");
            }
        });
    }

    /// 전송의 경로 변경을 감시해 셸 상태를 맞춘다.
    fn spawn_proxy_watcher(self: &Arc<Self>) {
        let mut changes = self.transport.proxy_changes();
        let coordinator = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                coordinator.sync_route_now().await;
                if changes.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    /// 전송의 현재 경로·세대에 셸 상태를 맞추고, 바뀌었으면 이전 창을 없애고
    /// 화면에 알린다. 상태 잠금을 쥐지 않은 곳에서 부른다.
    async fn sync_route_now(self: &Arc<Self>) {
        self.sync_route_and_apply(|_| ());
    }

    /// 상태 잠금 안에서 전송의 현재 경로 세대를 읽어 셸을 맞춘다. 세대가
    /// 올라갔으면 이전 경로의 상태 기계·확인·닫기·자동 열기 예약을 버리고
    /// 창 핸들을 돌려준다. 호출자는 잠금 밖에서 그 핸들을 없앤다.
    fn sync_route_locked(&self, runtime: &mut Runtime) -> RouteSync {
        let (_, generation) = self.transport.proxy_route_with_generation(&self.site_home);
        let before = runtime.machine.status().revision;
        if generation <= runtime.route_generation {
            return RouteSync {
                before,
                status: runtime.machine.status(),
                window_to_destroy: None,
            };
        }
        let window_to_destroy = runtime.advance_route(generation);
        self.route_generation_tx.send_replace(generation);
        self.close_done.notify_waiters();
        RouteSync {
            before,
            status: runtime.machine.status(),
            window_to_destroy,
        }
    }

    /// 상태 잠금 안에서 경로 세대가 아직 이 시도의 세대인지 본다.
    fn route_generation_is_current(&self, runtime: &Runtime, route_generation: u64) -> bool {
        runtime.route_generation == route_generation
            && self.current_transport_generation() == route_generation
    }

    /// 창을 여는 도중 경로가 바뀌었으면 상태를 맞추고 창 등록을 지운다.
    /// 호출자는 잠금 밖에서 돌려받은 이전 창을 없애고 상태를 알린다.
    fn abandon_stale_open(
        &self,
        runtime: &mut Runtime,
        route_generation: u64,
        window_id: u64,
    ) -> Option<RouteSync> {
        if self.route_generation_is_current(runtime, route_generation) {
            return None;
        }
        let sync = self.sync_route_locked(runtime);
        runtime.clear_window_registration(window_id);
        Some(sync)
    }

    /// 상태 잠금 안에서 경로 세대를 맞추고 `apply`를 실행한 뒤, 잠금 밖에서
    /// 이전 경로의 창을 없애고 바뀐 상태를 알린다. 경로 전환과 `apply`의 상태
    /// 변화가 같은 잠금 안에서 이어져도 전환 전 revision과 마지막 상태를 비교해
    /// 알림이 빠지지 않는다.
    fn sync_route_and_apply<T>(&self, apply: impl FnOnce(&mut Runtime) -> T) -> T {
        self.sync_route_and_apply_then(apply, |_| {})
    }

    /// [`Self::sync_route_and_apply`]와 같고, 잠금 밖에서 알리기 전에 `apply`가
    /// 돌려준 값에서 창을 꺼내 정리할 수 있다.
    fn sync_route_and_apply_then<T>(
        &self,
        apply: impl FnOnce(&mut Runtime) -> T,
        before_publish: impl FnOnce(&mut T),
    ) -> T {
        let (before, status, window_to_destroy, mut result) = {
            let mut runtime = self.lock_runtime();
            let sync = self.sync_route_locked(&mut runtime);
            let result = apply(&mut runtime);
            let status = runtime.machine.status();
            (sync.before, status, sync.window_to_destroy, result)
        };
        before_publish(&mut result);
        destroy_window_handle(window_to_destroy);
        self.publish_if_changed(before, &status);
        result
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

    /// 전송의 현재 경로 세대. 셸 상태 잠금을 쥔 채 읽어도 되는 전송 상태 읽기다.
    fn current_transport_generation(&self) -> u64 {
        self.transport
            .proxy_route_with_generation(&self.site_home)
            .1
    }

    fn notify_window_change(&self) {
        self.window_changes.send_replace(());
    }

    /// 저장 명령이 설정 저장에 성공한 뒤 부른다. 지금 전송 경로 세대보다 앞선
    /// 세대로 만든 창이 아직 남아 있으면 모두 사라질 때까지 상한을 두고
    /// 기다린다. 그런 창이 없으면 상태만 맞추고 바로 돌아온다.
    pub async fn finish_settings_save(&self) {
        self.sync_route_and_apply(|_| ());
        self.wait_for_older_generation_windows().await;
    }

    /// 창이 사라지기를 기다리는 공통 반복. `done`이 참이 되면 바로 돌아오고,
    /// 상한을 넘으면 거짓을 돌려준다. 셸 상태 잠금은 확인하는 동안만 잡는다.
    async fn wait_until_window_condition(&self, mut done: impl FnMut(&Runtime) -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + WINDOW_GONE_TIMEOUT;
        let mut changes = self.window_changes.subscribe();
        loop {
            if done(&self.lock_runtime()) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return false;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => return false,
            }
        }
    }

    /// 현재 전송 세대보다 앞선 세대로 만든 추적 중 창이 모두 사라질 때까지
    /// 기다린다. 상한을 넘으면 성공으로 돌아오고, 창 파괴와 이동 차단은 각자의
    /// 경로에서 계속된다.
    async fn wait_for_older_generation_windows(&self) {
        self.wait_until_window_condition(|runtime| {
            let current_generation = self.current_transport_generation();
            !runtime
                .tracked_windows
                .values()
                .any(|generation| *generation < current_generation)
        })
        .await;
    }

    /// 이 번호의 창이 추적 목록에서 사라질 때까지 기다린다. 라벨이 같은 새 창이
    /// 열려도 번호가 다르면 이전 창의 사라짐으로 세지 않는다.
    async fn wait_until_tracked_window_gone(&self, window_id: u64) -> bool {
        self.wait_until_window_condition(|runtime| {
            !runtime.tracked_windows.contains_key(&window_id)
        })
        .await
    }

    /// 인증 창의 이동을 허용할지 판단한다. 호출자는 메인 스레드일 수 있다.
    /// 셸 상태 잠금은 잡지 않고 전송의 현재 경로 세대만 짧게 읽는다.
    fn navigation_is_allowed(
        &self,
        candidate: &Url,
        site_origin: &SiteOrigin,
        window_route_generation: u64,
    ) -> bool {
        is_allowed_clearance_navigation(candidate, site_origin)
            && self.current_transport_generation() == window_route_generation
    }

    /// 번호 등록 → 만들기 → 표시 → 상태 반영을 한 곳에서 실행한다. 만들기·표시는
    /// 상태 잠금 밖에서 부르고, 표시가 성공하면 같은 잠금 안에서
    /// [`Runtime::window_opened`]가 창 핸들을 저장하며 `verifying`으로 바꾼다.
    /// 성공으로 끝나는 시점까지 전송의 현재 경로 세대가 같을 때만 반영한다.
    /// 실패하면 등록을 해제해 만든 창을 함께 돌려준다.
    fn open_window_in_order_at<W, B, S>(
        &self,
        new_window: NewWindow,
        route_generation: u64,
        build: B,
        show: S,
    ) -> Result<(u64, W), OpenWindowFailure<W>>
    where
        B: FnOnce(u64) -> Result<W, String>,
        S: FnOnce(&W) -> Result<(), String>,
        W: DestroyableWindow + Clone + 'static,
    {
        let window_id = {
            let mut runtime = self.lock_runtime();
            if !self.route_generation_is_current(&runtime, route_generation) {
                return Err(OpenWindowFailure::RouteChanged(None));
            }
            runtime.register_window_for_open(route_generation)
        };
        let window = match build(window_id) {
            Ok(window) => window,
            Err(reason) => {
                let removed = {
                    let mut runtime = self.lock_runtime();
                    runtime.clear_window_registration(window_id);
                    runtime.tracked_windows.remove(&window_id).is_some()
                };
                if removed {
                    self.notify_window_change();
                }
                return Err(OpenWindowFailure::Engine(window_build_error(&reason), None));
            }
        };
        let stale = {
            let mut runtime = self.lock_runtime();
            self.abandon_stale_open(&mut runtime, route_generation, window_id)
        };
        if let Some(sync) = stale {
            destroy_window_handle(sync.window_to_destroy);
            self.publish_if_changed(sync.before, &sync.status);
            return Err(OpenWindowFailure::RouteChanged(Some(window)));
        }
        let shown = show(&window);
        let (before, outcome, old_window) = {
            let mut runtime = self.lock_runtime();
            let before = runtime.machine.status().revision;
            match self.abandon_stale_open(&mut runtime, route_generation, window_id) {
                Some(sync) => (
                    before,
                    Err(OpenWindowFailure::RouteChanged(None)),
                    sync.window_to_destroy,
                ),
                None => {
                    let outcome: Result<ClearanceStatus, OpenWindowFailure<W>> = match shown {
                        Err(reason) => {
                            runtime.clear_window_registration(window_id);
                            Err(OpenWindowFailure::Engine(window_show_error(&reason), None))
                        }
                        Ok(()) => {
                            match runtime.window_opened(
                                window_id,
                                new_window,
                                Box::new(window.clone()),
                            ) {
                                Some(status) => Ok(status),
                                None => Err(OpenWindowFailure::Engine(
                                    window_show_error(
                                        "the clearance window closed before it could be shown",
                                    ),
                                    None,
                                )),
                            }
                        }
                    };
                    (before, outcome, None)
                }
            }
        };
        destroy_window_handle(old_window);
        match outcome {
            Ok(status) => {
                self.publish_if_changed(before, &status);
                Ok((window_id, window))
            }
            Err(OpenWindowFailure::Engine(error, _)) => {
                Err(OpenWindowFailure::Engine(error, Some(window)))
            }
            Err(OpenWindowFailure::RouteChanged(_)) => {
                let status = self.status();
                self.publish_if_changed(before, &status);
                Err(OpenWindowFailure::RouteChanged(Some(window)))
            }
        }
    }
}

/// 잠금 밖에서 이전 경로의 창 핸들을 없앤다. 실패는 기록만 한다.
fn destroy_window_handle(window: Option<Box<dyn DestroyableWindow>>) {
    if let Some(window) = window {
        if let Err(error) = window.destroy() {
            eprintln!("Clearance: could not destroy the clearance window: {error}");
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
        self.open_window_for(OpenIntent::Manual).await
    }

    /// 인증 창을 연다. 수동 열기는 경로가 바뀌면 최신 경로로 다시 시도하고,
    /// 자동 열기는 예약한 챌린지의 경로 세대가 아니면 아무 창도 열지 않는다.
    async fn open_window_for(self: &Arc<Self>, intent: OpenIntent) -> Result<(), EngineError> {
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
        loop {
            self.sync_route_now().await;
            // 닫기 처리(쿠키 읽기·창 제거·최종 상태 반영)가 끝나기를 기다린다.
            // 이 사이 상태가 바뀌었을 수 있으므로 계획도 매번 다시 세운다. 이
            // 재확인이 없으면 늦은 finalize_close가 새 창의 상태를 덮어쓴다.
            self.wait_for_close_sequence().await?;
            self.sync_route_now().await;
            if let OpenIntent::Auto(expected) = intent {
                if self.lock_runtime().route_generation != expected {
                    return Ok(());
                }
            }
            let existing = app.get_webview_window(CLEARANCE_WINDOW_LABEL);
            let mut needs_wait_gone = false;
            let planned = {
                let mut runtime = self.lock_runtime();
                let snapshot = self.transport.proxy_route_with_generation(&self.site_home);
                if snapshot.1 != runtime.route_generation {
                    continue;
                }
                if let OpenIntent::Auto(expected) = intent {
                    if runtime.route_generation != expected {
                        return Ok(());
                    }
                }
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
                    plan @ OpenPlan::Create(_) if existing.is_none() => {
                        // 계획을 세우는 사이에 닫기가 시작됐다면 그 결과를 반영한 뒤
                        // 다시 계획한다. 창이 없으면 그 사이 새 닫기 요청은 시작될 수 없다.
                        if runtime.closing {
                            continue;
                        }
                        Some((snapshot, plan))
                    }
                    OpenPlan::Create(_) => {
                        needs_wait_gone = true;
                        None
                    }
                }
            };
            if needs_wait_gone {
                if !wait_until_window_gone(&app).await {
                    return Err(internal_error(
                        "The previous clearance window did not close in time.",
                    ));
                }
                // 창이 사라진 직후에는 아직 finalize_close 전일 수 있다. 루프
                // 처음으로 돌아가 closing이 풀릴 때까지 기다린다.
                continue;
            }
            let (snapshot, plan) =
                planned.expect("a plan is chosen unless waiting for the old window");
            let OpenPlan::Create(new_window) = plan else {
                return Err(internal_error("The clearance window could not be planned."));
            };
            let route = snapshot.0;
            let route_generation = snapshot.1;

            // 프로필 폴더는 경로 스냅샷에서 고른다. 실패하면 상태는 그대로 두고
            // io_error와 경로를 돌려준다.
            let profile_dir = clearance_profile_dir(&self.data_dir, &route);
            if let Err(reason) = ensure_data_dir(&profile_dir).await {
                return Err(data_dir_error(&profile_dir, &reason));
            }

            // 번호 등록부터 상태 반영까지 open_window_in_order_at이 처리한다.
            let build_url = new_window.url.clone();
            let (opened, opened_window_id) = {
                let window_id_slot = std::cell::Cell::new(0u64);
                let opened = self.open_window_in_order_at(
                    new_window,
                    route_generation,
                    |window_id| {
                        window_id_slot.set(window_id);
                        let window = self.build_window(
                            &app,
                            &build_url,
                            window_id,
                            route_generation,
                            &route,
                            &profile_dir,
                        )?;
                        if let Some(position) = app
                            .get_webview_window(MAIN_WINDOW_LABEL)
                            .and_then(|main| clearance_window_placement(&main))
                        {
                            if let Err(error) = window.set_position(position) {
                                eprintln!(
                                    "Clearance: could not position the clearance window: {error}"
                                );
                            }
                        }
                        Ok(window)
                    },
                    |window| window.show().map_err(|error| error.to_string()),
                );
                (opened, window_id_slot.get())
            };
            let (_, window) = match opened {
                Ok(opened) => opened,
                Err(OpenWindowFailure::Engine(error, window)) => {
                    if let Some(window) = window {
                        self.discard_unshown_window(&window, opened_window_id).await;
                    }
                    return Err(error);
                }
                Err(OpenWindowFailure::RouteChanged(window)) => {
                    if let Some(window) = window {
                        self.discard_unshown_window(&window, opened_window_id).await;
                    }
                    match intent {
                        OpenIntent::Manual => continue,
                        OpenIntent::Auto(_) => return Ok(()),
                    }
                }
            };

            if let Err(error) = window.set_focus() {
                eprintln!("Clearance: could not focus the clearance window: {error}");
            }
            return Ok(());
        }
    }

    /// 표시하지 못했거나 경로가 바뀌어 버린 창을 없애고, 그 창 번호의 기록이
    /// 사라질 때까지 기다린다. 라벨이 같은 새 창이 열려도 이전 창을 기다린다.
    async fn discard_unshown_window(&self, window: &WebviewWindow<R>, window_id: u64) {
        if let Err(error) = window.destroy() {
            eprintln!("Clearance: could not destroy the unshown clearance window: {error}");
        } else if !self.wait_until_tracked_window_gone(window_id).await {
            eprintln!("Clearance: the unshown clearance window did not disappear in time");
        }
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
        route_generation: u64,
        route: &ProxyRoute,
        profile_dir: &Path,
    ) -> Result<WebviewWindow<R>, String> {
        let site_origin = self.site_origin.clone();
        let page_load_coordinator = Arc::clone(self);
        let navigation_coordinator = Arc::clone(self);
        let browser_args = clearance_browser_args(route, &self.site_origin);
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
        .additional_browser_args(&browser_args)
        .data_directory(profile_dir.to_path_buf())
        .on_navigation(move |candidate| {
            navigation_coordinator.navigation_is_allowed(candidate, &site_origin, route_generation)
        })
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
        let (request, close_id) = {
            let mut runtime = self.lock_runtime();
            if !runtime.is_current_window(window_id) {
                return;
            }
            let request = runtime.begin_close();
            (request, runtime.closing_owner)
        };
        match request {
            CloseRequest::Allow => {
                // 추가 확인 없이 닫힌다.
            }
            CloseRequest::HideAndObserve { verify_url } => {
                let Some(close_id) = close_id else {
                    return;
                };
                api.prevent_close();
                // X를 누른 즉시 창을 숨긴다. 쿠키를 읽는 동안에도 창이 보이지
                // 않아야 하고, 확인이 오래 걸려도 창은 남지 않는다.
                if let Err(error) = window.hide() {
                    eprintln!("Clearance: could not hide the clearance window: {error}");
                }
                let coordinator = Arc::clone(self);
                let window = window.clone();
                tauri::async_runtime::spawn(async move {
                    coordinator
                        .finish_close(window, verify_url, close_id, window_id)
                        .await;
                });
            }
        }
    }

    /// 숨긴 창에서 쿠키·User-Agent를 읽고 창을 없앤 뒤 최종 결과를 반영한다.
    ///
    /// 경로가 바뀌면 관찰을 기다리지 않고 창만 끝까지 없앤 뒤, 이전 흐름이
    /// 새 닫기나 새 창의 상태를 건드리지 않고 빠진다.
    async fn finish_close(
        self: Arc<Self>,
        window: WebviewWindow<R>,
        verify_url: Url,
        close_id: u64,
        window_id: u64,
    ) {
        let mut route_changes = self.route_generation_tx.subscribe();
        let _ = *route_changes.borrow_and_update();
        let still_current = {
            let runtime = self.lock_runtime();
            runtime.closing_owner == Some(close_id)
        };
        let observation = if still_current {
            tokio::select! {
                biased;
                _ = route_changes.changed() => None,
                observation = self.read_observation(&window, verify_url) => observation,
            }
        } else {
            None
        };
        // 쿠키·UA를 읽은 뒤 창을 없앤다. 확인은 창이 없는 상태에서 시작한다.
        if let Err(error) = window.destroy() {
            eprintln!("Clearance: could not destroy the clearance window: {error}");
        } else if !self.wait_until_tracked_window_gone(window_id).await {
            eprintln!("Clearance: the clearance window did not disappear in time");
        }

        let (before, status) = {
            let mut runtime = self.lock_runtime();
            if runtime.closing_owner != Some(close_id) {
                return;
            }
            let before = runtime.machine.status().revision;
            let outcome = runtime.machine.finalize_close(observation);
            self.apply_check_instruction(&mut runtime, outcome.instruction);
            (before, outcome.status)
        };
        self.publish_if_changed(before, &status);

        // 닫기 과정이 끝났다. 기다리던 열기 요청을 깨운다.
        let owned_closing = {
            let mut runtime = self.lock_runtime();
            if runtime.closing_owner == Some(close_id) {
                runtime.closing = false;
                runtime.closing_owner = None;
                true
            } else {
                false
            }
        };
        if owned_closing {
            self.close_done.notify_waiters();
        }
    }
}

impl<R: TauriRuntime> ClearanceCoordinator<R> {
    /// 창이 실제로 사라졌을 때. 창 번호 기록은 현재 창인지와 무관하게 먼저 지운다.
    /// 닫기 흐름에서 이미 넘긴 창이거나 새 창으로 대체된 옛 창이면 상태 기계와
    /// 진행 중인 확인은 건드리지 않는다. 지금 창이 예상 밖으로 파괴됐으면 확인을
    /// 취소하고 `verifying`·`checking`을 `required`/`idle`로 되돌린다.
    fn on_destroyed(self: &Arc<Self>, window_id: u64) {
        let (before, status, tracked_removed) = {
            let mut runtime = self.lock_runtime();
            let tracked_removed = runtime.tracked_windows.remove(&window_id).is_some();
            if !runtime.is_current_window(window_id) {
                (0, None, tracked_removed)
            } else {
                runtime.open_window = None;
                let before = runtime.machine.status().revision;
                match runtime.machine.window_destroyed() {
                    Some(outcome) => {
                        runtime.cancel_check();
                        (before, Some(outcome.status), tracked_removed)
                    }
                    None => (before, None, tracked_removed),
                }
            }
        };
        if tracked_removed {
            self.notify_window_change();
        }
        if let Some(status) = status {
            self.publish_if_changed(before, &status);
        }
    }
}

impl<R: TauriRuntime> ClearanceCoordinator<R> {
    /// PageLoad Finished 관찰 처리. 쿠키·UA는 비동기로 읽어 온다.
    async fn handle_page_loaded(self: Arc<Self>, event_window: WebviewWindow<R>, window_id: u64) {
        // 창 열기(창 생성 → window_opened)가 끝날 때까지 기다린다. 초기 페이지
        // 로드가 window_opened보다 먼저 끝나도 관찰을 잃지 않는다.
        let _gate = self.window_gate.lock().await;
        let (before, verify_url, window_to_destroy) = {
            let mut runtime = self.lock_runtime();
            let sync = self.sync_route_locked(&mut runtime);
            let verify_url = if runtime.is_current_window(window_id) {
                runtime.machine.verification_url().cloned()
            } else {
                None
            };
            (sync.before, verify_url, sync.window_to_destroy)
        };
        destroy_window_handle(window_to_destroy);
        let Some(verify_url) = verify_url else {
            let status = self.status();
            self.publish_if_changed(before, &status);
            return;
        };
        let Some(observation) = self.read_observation(&event_window, verify_url).await else {
            return;
        };
        self.sync_route_and_apply(|runtime| {
            if runtime.is_current_window(window_id) {
                let outcome = runtime.machine.page_load_observed(observation);
                self.apply_check_instruction(runtime, outcome.instruction);
            }
        });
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
        let route_generation = runtime.route_generation;
        let task = tauri::async_runtime::spawn(async move {
            coordinator
                .run_check(check_id, session, verify_url, route_generation)
                .await;
        });
        runtime.check_task = Some(task);
    }

    /// 다운로드용 연결로 후보 세션을 확인하고, 상태 잠금 안에서 상태 기계가 그
    /// 결과를 받아들였을 때만 통과한 세션을 설치한다.
    async fn run_check(
        self: Arc<Self>,
        check_id: u64,
        session: ClearanceSession,
        verify_url: Url,
        route_generation: u64,
    ) {
        let verified = self
            .transport
            .verify_session_at(session, &verify_url, route_generation)
            .await;
        self.sync_route_and_apply_then(
            |runtime| {
                if runtime.route_generation != route_generation
                    || matches!(&verified, Err(TransportError::NetworkChanged))
                {
                    // 경로가 바뀌었거나 바뀌는 중에 끝난 확인이다. 실패로 반영하지 않고
                    // 현재 전송 경로에 맞춘 상태만 내보낸다.
                    return None;
                }
                let check_result = match &verified {
                    Ok(_) => Ok(()),
                    Err(error) => Err(error.clone()),
                };
                let outcome = runtime.machine.check_finished(check_id, check_result);
                // 취소되었거나 다른 확인으로 대체된 결과는 세션을 바꾸지 않는다.
                // 받아들인 통과 결과만 같은 상태 잠금 안에서 설치한다.
                if outcome.accepted {
                    if let Ok(verified) = verified {
                        match self.transport.install_session(verified) {
                            Ok(()) => {}
                            Err(TransportError::NetworkChanged) => {
                                // 확인과 설치는 통과했지만 그 사이 경로가 바뀌었다.
                                // ready를 내보내지 않고 경로 전환으로 정리한다.
                                let resync = self.sync_route_locked(runtime);
                                return resync.window_to_destroy;
                            }
                            Err(error) => {
                                eprintln!(
                                    "Clearance: could not install the verified session: {error}"
                                );
                            }
                        }
                    }
                }
                if outcome.instruction == Some(Instruction::CloseWindow) {
                    runtime.open_window.take().and_then(|window| window.handle)
                } else {
                    None
                }
            },
            |window| destroy_window_handle(window.take()),
        );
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
    async fn challenge_received(
        self: Arc<Self>,
        challenged_url: Url,
        rejected: bool,
        route_generation: u64,
    ) {
        let auto_open_generation = self.sync_route_and_apply(|runtime| {
            if route_generation != runtime.route_generation {
                // 이전 경로에서 낸 늦은 알림이다. 상태를 바꾸거나 창을 열지 않는다.
                return None;
            }
            runtime.machine.challenge_received(challenged_url);
            if rejected {
                return None;
            }
            if self.app.get().is_some() {
                Some(runtime.route_generation)
            } else {
                runtime.auto_open_generation = Some(runtime.route_generation);
                None
            }
        });
        if let Some(generation) = auto_open_generation {
            self.spawn_auto_open(generation);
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
    use hentaipaw_engine::{
        ProxyEndpoint, ProxyMode, ProxySettings, RetryPolicy, SiteRequest, SiteTransport,
        SystemProxySettings,
    };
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
    fn the_test_site_override_keeps_clearance_navigation_inside_loopback() {
        for (raw, allowed) in [
            (
                "http://127.0.0.1:48777/",
                "http://127.0.0.1:48777/articles/1",
            ),
            (
                "http://localhost:48777/",
                "http://localhost:48777/articles/1",
            ),
            ("http://[::1]:48777/", "http://[::1]:48777/articles/1"),
        ] {
            let site = origin(raw);
            assert!(is_allowed_clearance_navigation(&url(allowed), &site));
            assert!(!is_allowed_clearance_navigation(
                &url("https://challenges.cloudflare.com/"),
                &site
            ));
            assert!(!is_allowed_clearance_navigation(
                &url("https://challenges.cloudflare.com/turnstile/v0/api.js"),
                &site
            ));
            assert!(!is_allowed_clearance_navigation(
                &url("https://hentaipaw.com/articles/1"),
                &site
            ));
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

    trait OpenWindowInOrderTestExt<R: TauriRuntime> {
        fn open_window_in_order<W, B, S>(
            &self,
            new_window: NewWindow,
            build: B,
            show: S,
        ) -> Result<(u64, W), (EngineError, Option<W>)>
        where
            B: FnOnce(u64) -> Result<W, String>,
            S: FnOnce(&W) -> Result<(), String>,
            W: DestroyableWindow + Clone + 'static;
    }

    impl<R: TauriRuntime> OpenWindowInOrderTestExt<R> for Arc<ClearanceCoordinator<R>> {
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
            let route_generation = self.lock_runtime().route_generation;
            self.open_window_in_order_at(new_window, route_generation, build, show)
                .map_err(|failure| match failure {
                    OpenWindowFailure::Engine(error, window) => (error, window),
                    OpenWindowFailure::RouteChanged(window) => (
                        window_show_error(
                            "the proxy route changed while the clearance window was opening",
                        ),
                        window,
                    ),
                })
        }
    }

    #[tokio::test]
    async fn provider_reports_a_challenge_as_required_and_defers_the_auto_open_without_an_app() {
        let coordinator = test_coordinator();
        assert_eq!(coordinator.status().state, ClearanceState::Idle);

        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
            .await;

        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
        assert!(status.error.is_none());
        assert!(
            coordinator.lock_runtime().auto_open_generation.is_some(),
            "앱 핸들이 없으면 자동 열기를 `attach_app` 뒤로 미룬다"
        );

        // 같은 required에서 URL만 바뀌면 revision은 그대로다.
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/viewer?articleId=42"), false, 0)
            .await;
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
    }

    #[tokio::test]
    async fn provider_reports_a_rejected_challenge_as_required_without_auto_open() {
        let coordinator = test_coordinator();
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), true, 0)
            .await;
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Required);
        assert_eq!(status.revision, 1);
        assert!(
            status.error.is_none(),
            "거부는 hold.rejected로 알리므로 clearance 오류를 함께 내지 않는다"
        );
        assert!(
            coordinator.lock_runtime().auto_open_generation.is_none(),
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
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
            .await;
        wait_for_automatic_window(&app, &coordinator).await;
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert_eq!(app.webview_windows().len(), 1);

        // 같은 보류에 두 번째 챌린지가 와도 창은 하나다.
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/viewer?articleId=42"), false, 0)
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
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
            .await;
        assert_eq!(coordinator.status().state, ClearanceState::Required);
        assert_eq!(coordinator.lock_runtime().auto_open_generation, Some(0));

        coordinator.attach_app(app.handle().clone());
        wait_for_automatic_window(&app, &coordinator).await;
        assert_eq!(coordinator.lock_runtime().auto_open_generation, None);
    }

    #[tokio::test]
    async fn a_rejected_challenge_does_not_open_a_window_but_a_manual_window_still_opens() {
        let (app, coordinator) = mock_coordinator();
        coordinator.attach_app(app.handle().clone());
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), true, 0)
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
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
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
            coordinator.lock_runtime().auto_open_generation.is_none(),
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
            .run_check(77, cancellation_session("new"), verify_url, 0)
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

    // -----------------------------------------------------------------
    // 경로 전환
    // -----------------------------------------------------------------

    async fn wait_for_condition(mut condition: impl FnMut() -> bool, message: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {message}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn route_coordinator(origin: &Url, clearance_root: &Path) -> Arc<ClearanceCoordinator> {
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
            clearance_root.to_path_buf(),
            transport,
        ))
    }

    fn mock_route_coordinator(
        clearance_root: &Path,
    ) -> (
        tauri::App<MockRuntime>,
        Arc<ClearanceCoordinator<MockRuntime>>,
    ) {
        let app = mock_app();
        let site_home = url("http://127.0.0.1:48777/");
        let site_origin = SiteOrigin::from_url(&site_home).expect("origin");
        let transport =
            Arc::new(ReqwestSiteTransport::new(site_origin.clone()).expect("transport"));
        let coordinator = Arc::new(ClearanceCoordinator::<MockRuntime>::new(
            site_home,
            site_origin,
            clearance_root.to_path_buf(),
            transport,
        ));
        (app, coordinator)
    }

    fn apply_http_route<R: TauriRuntime>(coordinator: &Arc<ClearanceCoordinator<R>>) -> u64 {
        let settings = ProxySettings {
            mode: ProxyMode::Http,
            address: "proxy.example:8080".to_string(),
        };
        let system = SystemProxySettings::default();
        coordinator
            .transport
            .prepare_proxy_route(&settings, &system)
            .expect("prepare proxy route");
        coordinator
            .transport
            .apply_proxy_route()
            .expect("the proxy route changes")
    }

    #[tokio::test]
    async fn route_switch_closes_the_open_window_and_resets_state_to_idle() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the clearance window opens");
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);

        apply_http_route(&coordinator);
        wait_for_condition(
            || {
                let runtime = coordinator.lock_runtime();
                runtime.machine.status().state == ClearanceState::Idle
                    && runtime.open_window.is_none()
                    && !runtime.is_current_window(window_id)
                    && window.destroys() == 1
            },
            "the route switch to close the old window and reset the state to idle",
        )
        .await;
        assert!(coordinator.status().error.is_none());
    }

    #[tokio::test]
    async fn route_switch_aborts_the_running_page_load_check() {
        let server = start_cancellation_server().await;
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator = route_coordinator(&server.origin, temp.path());
        let challenge_url = server.origin.join("articles/42").expect("challenge URL");
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(challenge_url);
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the challenge window opens");
        let status = {
            let mut runtime = coordinator.lock_runtime();
            let outcome = runtime
                .machine
                .page_load_observed(cancellation_observation());
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            outcome.status
        };
        assert_eq!(status.state, ClearanceState::Checking);
        wait_for_event(&server.probe, "started", "old").await;

        apply_http_route(&coordinator);
        wait_for_event(&server.probe, "cancelled", "old").await;
        wait_for_condition(
            || {
                let runtime = coordinator.lock_runtime();
                runtime.machine.status().state == ClearanceState::Idle
                    && runtime.open_window.is_none()
                    && !runtime.is_current_window(window_id)
                    && window.destroys() == 1
            },
            "the route switch to close the window and reset the checking state to idle",
        )
        .await;
        assert!(coordinator.status().error.is_none());
    }

    #[tokio::test]
    async fn route_switch_aborts_the_running_final_check() {
        let server = start_cancellation_server().await;
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator = route_coordinator(&server.origin, temp.path());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime
                .machine
                .challenge_received(server.origin.join("articles/42").expect("challenge URL"));
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let _ = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the window opens");
        {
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
        }
        wait_for_event(&server.probe, "started", "old").await;

        apply_http_route(&coordinator);
        wait_for_event(&server.probe, "cancelled", "old").await;
        wait_for_condition(
            || coordinator.status().state == ClearanceState::Idle,
            "the route switch to reset the state to idle",
        )
        .await;
        assert!(coordinator.status().error.is_none());
    }

    #[tokio::test]
    async fn a_new_route_challenge_arriving_before_the_switch_handler_is_kept() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());

        let generation = apply_http_route(&coordinator);
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, generation)
            .await;
        wait_for_automatic_window(&app, &coordinator).await;
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert_eq!(app.webview_windows().len(), 1);
        let entries: Vec<_> = std::fs::read_dir(temp.path())
            .expect("clearance root")
            .collect::<Result<Vec<_>, _>>()
            .expect("clearance entries");
        assert_eq!(
            entries.len(),
            1,
            "the window must use the new route's profile folder"
        );
    }

    #[tokio::test]
    async fn a_late_challenge_from_the_previous_route_is_ignored() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let _ = apply_http_route(&coordinator);

        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
            .await;
        let status = coordinator.status();
        assert_eq!(status.state, ClearanceState::Idle);
        assert!(status.error.is_none());
        tokio::task::yield_now().await;
        assert!(
            app.webview_windows().is_empty(),
            "a stale challenge must not open a window"
        );
    }

    #[tokio::test]
    async fn an_auto_open_scheduled_for_the_old_route_does_not_open_after_a_switch() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let gate = coordinator.window_gate.lock().await;
        Arc::clone(&coordinator)
            .challenge_received(url("http://127.0.0.1:48777/articles/42"), false, 0)
            .await;
        assert_eq!(coordinator.status().state, ClearanceState::Required);
        // 예약된 자동 열기 작업이 게이트에서 기다리게 둔다.
        tokio::task::yield_now().await;

        let _ = apply_http_route(&coordinator);
        wait_for_condition(
            || coordinator.status().state == ClearanceState::Idle,
            "the route switch to reset the state to idle",
        )
        .await;
        drop(gate);
        // 자동 열기 작업이 게이트를 놓고 끝날 때까지 기다린다.
        let _reacquired = coordinator.window_gate.lock().await;
        assert!(
            app.webview_windows().is_empty(),
            "a scheduled auto-open must follow the generation of its challenge"
        );
        let entries = std::fs::read_dir(temp.path())
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(
            entries, 0,
            "the stale auto-open must not even create a route profile folder"
        );
    }

    #[test]
    fn a_route_switch_while_building_discards_the_old_route_window() {
        let temp = tempfile::tempdir().expect("tempdir");
        let coordinator = route_coordinator(&url("http://127.0.0.1:48777/"), temp.path());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let result = coordinator.open_window_in_order_at(
            plan,
            0,
            |window_id| {
                assert!(apply_http_route(&coordinator) > 0);
                Ok(TestWindow::new(window_id))
            },
            |_| Ok(()),
        );
        assert!(
            matches!(result, Err(OpenWindowFailure::RouteChanged(Some(_)))),
            "a window built for the previous route must be discarded"
        );
        let runtime = coordinator.lock_runtime();
        assert!(runtime.open_window.is_none());
        assert_eq!(runtime.machine.status().state, ClearanceState::Idle);
    }

    fn endpoint_route(kind: ProxyKind, host: &str, port: u16) -> ProxyRoute {
        ProxyRoute::Proxy(ProxyEndpoint {
            kind,
            host: host.to_string(),
            port,
        })
    }

    #[test]
    fn clearance_browser_args_keep_wry_defaults_and_encode_the_route() {
        // 설치된 wry 0.58.2 `webview2/mod.rs`의 기본 인자와 `src/lib.rs`의
        // autoplay 기본값(true)에서 읽은 고정 문자열이다.
        const DEFAULTS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";
        let production = origin("https://hentaipaw.com/");
        assert_eq!(
            clearance_browser_args(&ProxyRoute::Direct, &production),
            format!("{DEFAULTS} --no-proxy-server")
        );
        assert_eq!(
            clearance_browser_args(
                &endpoint_route(ProxyKind::Http, "proxy.example", 80),
                &production,
            ),
            format!("{DEFAULTS} --proxy-server=http://proxy.example:80")
        );
        assert_eq!(
            clearance_browser_args(
                &endpoint_route(ProxyKind::Socks4, "127.0.0.1", 1080),
                &production,
            ),
            format!("{DEFAULTS} --proxy-server=socks4://127.0.0.1:1080")
        );
        assert_eq!(
            clearance_browser_args(
                &endpoint_route(ProxyKind::Socks5, "[2001:db8::1]", 1080),
                &production,
            ),
            format!("{DEFAULTS} --proxy-server=socks5://[2001:db8::1]:1080")
        );
    }

    #[test]
    fn test_site_clearance_browser_args_route_all_requests_through_a_closed_loopback_proxy() {
        const EXPECTED: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required --proxy-server=http://127.0.0.1:9 --proxy-bypass-list=<-loopback>;localhost;127.0.0.0/8;[::1]";
        for raw in [
            "http://127.0.0.1:48777/",
            "http://localhost:48777/",
            "http://[::1]:48777/",
        ] {
            let site = origin(raw);
            assert_eq!(clearance_browser_args(&ProxyRoute::Direct, &site), EXPECTED);
            assert_eq!(
                clearance_browser_args(
                    &endpoint_route(ProxyKind::Http, "proxy.example", 8080),
                    &site,
                ),
                EXPECTED
            );
        }
    }

    #[test]
    fn loopback_only_transport_uses_direct_route_with_loopback_blocking_clearance_args() {
        let site = url("http://127.0.0.1:48777/");
        let site_origin = SiteOrigin::from_url(&site).expect("origin");
        let transport =
            ReqwestSiteTransport::loopback_only(site_origin.clone()).expect("loopback transport");
        let settings = ProxySettings {
            mode: ProxyMode::Http,
            address: "proxy.example:8080".to_string(),
        };
        let system = SystemProxySettings::default();
        transport
            .prepare_proxy_route(&settings, &system)
            .expect("prepare ignored route");
        assert_eq!(transport.apply_proxy_route(), None);
        let (route, generation) = transport.proxy_route_with_generation(&site);
        assert_eq!(route, ProxyRoute::Direct);
        assert_eq!(generation, 0);
        assert_eq!(
            clearance_browser_args(&route, &site_origin),
            format!("{WRY_DEFAULT_BROWSER_ARGS} {LOOPBACK_ONLY_BROWSER_ARGS}")
        );
    }

    #[test]
    fn clearance_profile_dirs_are_stable_opaque_and_route_specific() {
        let root = Path::new(r"C:\data\clearance");
        let direct = clearance_profile_dir(root, &ProxyRoute::Direct);
        let http =
            clearance_profile_dir(root, &endpoint_route(ProxyKind::Http, "proxy.example", 80));
        let socks4 =
            clearance_profile_dir(root, &endpoint_route(ProxyKind::Socks4, "127.0.0.1", 1080));
        let socks5 = clearance_profile_dir(
            root,
            &endpoint_route(ProxyKind::Socks5, "[2001:db8::1]", 1080),
        );
        // 고정 경로 키의 SHA-256 앞 16바이트를 독립 계산 도구로 구한 값이다.
        assert_eq!(direct, root.join("p-dc52b6ffaf24c1bfa8b404950efe0006"));
        assert_eq!(http, root.join("p-0fab5c65e32083b65a2fff47d76f99ff"));
        assert_eq!(socks4, root.join("p-060d0b192310eeb2aa61a2c13938073f"));
        assert_eq!(socks5, root.join("p-a9e963170613b21929a0b03bd07e21be"));
        assert_eq!(
            clearance_profile_dir(root, &ProxyRoute::Direct),
            direct,
            "the same route must keep the same profile folder"
        );
        for path in [&direct, &http, &socks4, &socks5] {
            assert!(path.starts_with(root));
            let name = path.file_name().expect("profile name").to_string_lossy();
            assert!(name.starts_with("p-"));
            assert!(!name.contains("proxy.example"));
            assert!(!name.contains("127.0.0.1"));
            assert!(!name.contains("2001:db8"));
        }
    }

    #[tokio::test]
    async fn manual_open_after_route_change_uses_new_route_before_the_watcher_runs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator
            .app
            .set(app.handle().clone())
            .expect("attach an app handle without starting the watcher");
        let before = coordinator.lock_runtime().route_generation;
        let after = apply_http_route(&coordinator);
        assert_eq!(after, before + 1);
        assert_eq!(
            coordinator.lock_runtime().route_generation,
            before,
            "no watcher is running to process the route change"
        );
        coordinator
            .open_window()
            .await
            .expect("manual open continues on the new route");
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert!(app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_some());
        let new_profile = clearance_profile_dir(
            temp.path(),
            &endpoint_route(ProxyKind::Http, "proxy.example", 8080),
        );
        let old_profile = clearance_profile_dir(temp.path(), &ProxyRoute::Direct);
        assert!(
            new_profile.is_dir(),
            "the new route profile folder must be selected"
        );
        assert!(
            !old_profile.exists(),
            "the old route profile folder must not be created"
        );
        let entries: Vec<_> = std::fs::read_dir(temp.path())
            .expect("clearance root")
            .map(|entry| entry.expect("clearance entry").file_name())
            .collect();
        assert_eq!(
            entries,
            vec![new_profile
                .file_name()
                .expect("new profile name")
                .to_os_string()],
            "only the new route profile folder exists"
        );
    }

    fn mock_route_coordinator_for(
        origin: &Url,
        clearance_root: &Path,
    ) -> (
        tauri::App<MockRuntime>,
        Arc<ClearanceCoordinator<MockRuntime>>,
    ) {
        let app = mock_app();
        let site_origin = SiteOrigin::from_url(origin).expect("origin");
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                site_origin.clone(),
                Duration::from_secs(2),
                RetryPolicy::default(),
            )
            .expect("transport"),
        );
        let coordinator = Arc::new(ClearanceCoordinator::<MockRuntime>::new(
            origin.clone(),
            site_origin,
            clearance_root.to_path_buf(),
            transport,
        ));
        (app, coordinator)
    }

    #[tokio::test]
    async fn a_check_ended_by_a_route_switch_never_publishes_failed_or_ready() {
        let server = start_cancellation_server().await;
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator_for(&server.origin, temp.path());
        coordinator.attach_app(app.handle().clone());
        let observed = Arc::new(Mutex::new(Vec::new()));
        let listener_observed = Arc::clone(&observed);
        let listener_id = app.listen_any(CLEARANCE_CHANGED_EVENT, move |event| {
            let status: ClearanceStatus =
                serde_json::from_str(event.payload()).expect("ClearanceStatus payload");
            listener_observed
                .lock()
                .expect("observed states lock")
                .push(status.state);
        });
        let challenge_url = server.origin.join("articles/42").expect("challenge URL");
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            runtime.machine.challenge_received(challenge_url);
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (_, window) = coordinator
            .open_window_in_order(plan, |window_id| Ok(TestWindow::new(window_id)), |_| Ok(()))
            .expect("the challenge window opens");
        let status = {
            let mut runtime = coordinator.lock_runtime();
            let outcome = runtime
                .machine
                .page_load_observed(cancellation_observation());
            coordinator.apply_check_instruction(&mut runtime, outcome.instruction);
            outcome.status
        };
        assert_eq!(status.state, ClearanceState::Checking);
        wait_for_event(&server.probe, "started", "old").await;

        apply_http_route(&coordinator);
        wait_for_condition(
            || {
                let runtime = coordinator.lock_runtime();
                runtime.machine.status().state == ClearanceState::Idle && window.destroys() == 1
            },
            "the route switch to end the check as idle",
        )
        .await;
        app.unlisten(listener_id);
        let states = observed.lock().expect("observed states lock").clone();
        assert!(
            !states.contains(&ClearanceState::Failed),
            "a route switch must not publish failed: {states:?}"
        );
        assert!(
            !states.contains(&ClearanceState::Ready),
            "a route switch must not publish ready: {states:?}"
        );
    }

    fn write_test_file(path: &Path, content: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create test parent");
        }
        std::fs::write(path, content).expect("write test file");
    }

    fn clearance_profile_for_test(root: &Path, suffix: u8) -> PathBuf {
        root.join(format!("p-{suffix:032x}"))
    }

    #[test]
    fn cleanup_removes_unused_and_legacy_webview_data_and_keeps_other_entries() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        write_test_file(&current.join("EBWebView").join("current.bin"), b"keep");
        let old = clearance_profile_for_test(&root, 0x22);
        write_test_file(&old.join("EBWebView").join("old.bin"), b"old");
        write_test_file(&root.join("EBWebView").join("legacy.bin"), b"legacy");
        write_test_file(&root.join("legacy-file.txt"), b"legacy");
        let user_like = root.join("p-user");
        write_test_file(&user_like.join("EBWebView").join("keep.bin"), b"keep-user");
        let outside = temp.path().join("outside.txt");
        write_test_file(&outside, b"outside");

        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));

        assert_eq!(
            std::fs::read(current.join("EBWebView").join("current.bin")).expect("current kept"),
            b"keep"
        );
        assert!(!old.exists());
        assert!(!root.join("EBWebView").exists());
        assert_eq!(
            std::fs::read(root.join("legacy-file.txt")).expect("unrelated file kept"),
            b"legacy"
        );
        assert_eq!(
            std::fs::read(user_like.join("EBWebView").join("keep.bin"))
                .expect("name-like user folder kept"),
            b"keep-user"
        );
        assert_eq!(
            std::fs::read(&outside).expect("outside untouched"),
            b"outside"
        );
        cleanup_unused_clearance_profiles(&temp.path().join("missing"), &current, Some(&[]));
    }

    #[test]
    fn cleanup_removes_only_webview_data_from_app_created_profile_folders() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        let old = clearance_profile_for_test(&root, 0x22);
        write_test_file(&old.join("EBWebView").join("old.bin"), b"webview");
        write_test_file(&old.join("user-download.zip"), b"user-file");
        write_test_file(&old.join("notes").join("readme.txt"), b"user-folder");

        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));

        assert!(
            !old.join("EBWebView").exists(),
            "WebView2 data in an old profile is removed"
        );
        assert_eq!(
            std::fs::read(old.join("user-download.zip")).expect("user file kept"),
            b"user-file"
        );
        assert_eq!(
            std::fs::read(old.join("notes").join("readme.txt")).expect("user folder kept"),
            b"user-folder"
        );
        assert!(old.exists(), "the folder remains while it holds user files");

        let empty_webview = clearance_profile_for_test(&root, 0x33);
        std::fs::create_dir_all(empty_webview.join("EBWebView")).expect("empty WebView folder");
        let empty_folder = clearance_profile_for_test(&root, 0x44);
        std::fs::create_dir_all(&empty_folder).expect("empty profile folder");
        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));
        assert!(!empty_webview.exists());
        assert!(
            !empty_folder.exists(),
            "an empty folder with an app profile name is removed"
        );

        for name in [
            "p-short",
            "p-0123456789abcdef0123456789abcde",
            "p-0123456789abcdef0123456789abcdef0",
            "p-0123456789ABCDEF0123456789ABCDEF",
            "p-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            let name_like = root.join(name);
            write_test_file(&name_like.join("EBWebView").join("keep.bin"), b"keep");
            cleanup_unused_clearance_profiles(&root, &current, Some(&[]));
            assert_eq!(
                std::fs::read(name_like.join("EBWebView").join("keep.bin"))
                    .expect("name-like user folder kept"),
                b"keep",
                "{name} must not be treated as an app profile"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_skips_a_profile_in_use_and_removes_it_on_the_next_start() {
        use std::os::windows::fs::OpenOptionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        std::fs::create_dir_all(&current).expect("current profile");
        let old = clearance_profile_for_test(&root, 0x22);
        let locked = old.join("EBWebView").join("locked.bin");
        write_test_file(&locked, b"locked");
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .expect("lock the file");

        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));
        assert!(old.exists(), "an in-use profile is skipped");

        drop(handle);
        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));
        assert!(!old.exists(), "the next start removes the skipped profile");
    }

    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .expect("run mklink /J");
        assert!(status.success(), "mklink /J failed for {}", link.display());
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_removes_junction_entries_without_touching_their_targets() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        std::fs::create_dir_all(&current).expect("current profile");
        let outside_inside = temp.path().join("outside-inside");
        let outside_direct = temp.path().join("outside-direct");
        let outside_legacy = temp.path().join("outside-legacy");
        write_test_file(&outside_inside.join("sentinel.txt"), b"inside-target");
        write_test_file(&outside_direct.join("sentinel.txt"), b"direct-target");
        write_test_file(&outside_legacy.join("sentinel.txt"), b"legacy-target");
        let old_profile = clearance_profile_for_test(&root, 0x22);
        std::fs::create_dir_all(old_profile.join("EBWebView")).expect("old profile");
        create_junction(
            &old_profile.join("EBWebView").join("inside-link"),
            &outside_inside,
        );
        create_junction(&root.join("EBWebView"), &outside_legacy);
        create_junction(&root.join("direct-link"), &outside_direct);

        cleanup_unused_clearance_profiles(&root, &current, Some(&[]));

        assert!(
            !old_profile.exists(),
            "old profile containing a junction is removed"
        );
        assert!(
            std::fs::symlink_metadata(root.join("EBWebView")).is_err(),
            "the legacy WebView data junction is removed as a link"
        );
        assert!(
            std::fs::symlink_metadata(root.join("direct-link")).is_ok(),
            "a junction that is not an auth profile is preserved"
        );
        assert_eq!(
            std::fs::read(outside_inside.join("sentinel.txt")).expect("inside target kept"),
            b"inside-target"
        );
        assert_eq!(
            std::fs::read(outside_direct.join("sentinel.txt")).expect("direct target kept"),
            b"direct-target"
        );
        assert_eq!(
            std::fs::read(outside_legacy.join("sentinel.txt")).expect("legacy target kept"),
            b"legacy-target"
        );
        std::fs::remove_dir(root.join("direct-link")).expect("remove test junction");
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_does_nothing_when_clearance_root_is_itself_a_junction() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("real-clearance");
        write_test_file(&target.join("EBWebView").join("keep.bin"), b"keep");
        let link = temp.path().join("clearance");
        create_junction(&link, &target);

        cleanup_unused_clearance_profiles(&link, &link.join("p-current"), Some(&[]));

        assert_eq!(
            std::fs::read(target.join("EBWebView").join("keep.bin")).expect("target kept"),
            b"keep"
        );
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "the clearance junction itself is left alone"
        );
        std::fs::remove_dir(&link).expect("remove junction link");
    }

    #[test]
    fn cleanup_keeps_webview_data_that_contains_protected_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        write_test_file(&current.join("EBWebView").join("current.bin"), b"current");
        let legacy_saved = root.join("EBWebView").join("saved");
        write_test_file(
            &legacy_saved.join("folder").join("001.webp"),
            b"legacy-folder",
        );
        write_test_file(&legacy_saved.join("archive.cbz"), b"legacy-archive");
        let old = clearance_profile_for_test(&root, 0x22);
        let old_saved = old.join("EBWebView").join("saved");
        write_test_file(&old_saved.join("folder").join("001.webp"), b"old-folder");
        write_test_file(&old_saved.join("archive.cbz"), b"old-archive");
        let old_itself = clearance_profile_for_test(&root, 0x44);
        write_test_file(
            &old_itself.join("EBWebView").join("saved.bin"),
            b"old-itself",
        );
        let unused = clearance_profile_for_test(&root, 0x33);
        write_test_file(&unused.join("EBWebView").join("unused.bin"), b"unused");
        let sibling = temp.path().join("outside").join("saved");
        write_test_file(&sibling.join("keep.bin"), b"outside");
        let protected = vec![
            legacy_saved.clone(),
            old_saved.join("folder"),
            old_saved.join("archive.cbz"),
            old_itself.join("EBWebView"),
            unused.join("EBWebView-copy").join("saved"),
            sibling.clone(),
        ];

        cleanup_unused_clearance_profiles(&root, &current, Some(&protected));

        assert_eq!(
            std::fs::read(legacy_saved.join("folder").join("001.webp"))
                .expect("legacy saved folder kept"),
            b"legacy-folder"
        );
        assert_eq!(
            std::fs::read(legacy_saved.join("archive.cbz")).expect("legacy saved archive kept"),
            b"legacy-archive"
        );
        assert_eq!(
            std::fs::read(old_saved.join("folder").join("001.webp"))
                .expect("old profile saved folder kept"),
            b"old-folder"
        );
        assert_eq!(
            std::fs::read(old_saved.join("archive.cbz")).expect("old profile saved archive kept"),
            b"old-archive"
        );
        assert_eq!(
            std::fs::read(old_itself.join("EBWebView").join("saved.bin"))
                .expect("protected EBWebView itself kept"),
            b"old-itself"
        );
        assert_eq!(
            std::fs::read(current.join("EBWebView").join("current.bin"))
                .expect("current profile kept"),
            b"current"
        );
        assert!(
            !unused.exists(),
            "an unused profile is still removed when only a name-prefix sibling is protected"
        );
        assert_eq!(
            std::fs::read(sibling.join("keep.bin")).expect("outside path untouched"),
            b"outside"
        );
    }

    #[test]
    fn cleanup_keeps_every_profile_when_protected_paths_are_unknown() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        write_test_file(&current.join("EBWebView").join("current.bin"), b"current");
        write_test_file(&root.join("EBWebView").join("legacy.bin"), b"legacy");
        let old = clearance_profile_for_test(&root, 0x22);
        write_test_file(&old.join("EBWebView").join("old.bin"), b"old");
        let unused = clearance_profile_for_test(&root, 0x33);
        write_test_file(&unused.join("EBWebView").join("unused.bin"), b"unused");

        cleanup_unused_clearance_profiles(&root, &current, None);

        assert_eq!(
            std::fs::read(root.join("EBWebView").join("legacy.bin")).expect("legacy kept"),
            b"legacy"
        );
        assert_eq!(
            std::fs::read(old.join("EBWebView").join("old.bin")).expect("old profile kept"),
            b"old"
        );
        assert_eq!(
            std::fs::read(unused.join("EBWebView").join("unused.bin")).expect("unused kept"),
            b"unused"
        );
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_matches_protected_paths_across_windows_case_separators_and_parent_segments() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("clearance");
        let current = clearance_profile_for_test(&root, 0x11);
        let legacy_saved = root.join("EBWebView").join("saved");
        write_test_file(&legacy_saved.join("keep.bin"), b"legacy");
        let old = clearance_profile_for_test(&root, 0x22);
        let old_saved = old.join("EBWebView").join("saved");
        write_test_file(&old_saved.join("keep.bin"), b"old");
        let verbatim = clearance_profile_for_test(&root, 0x55);
        let verbatim_saved = verbatim.join("EBWebView").join("saved");
        write_test_file(&verbatim_saved.join("keep.bin"), b"verbatim");
        let variant = |path: &Path| {
            let raw = path.to_string_lossy().replace('\\', "/").to_lowercase();
            PathBuf::from(format!("{raw}/nested/../"))
        };
        let protected = vec![
            variant(&legacy_saved),
            variant(&old_saved),
            PathBuf::from(format!(r"\\?\{}", verbatim_saved.display())),
        ];

        cleanup_unused_clearance_profiles(&root, &current, Some(&protected));

        assert_eq!(
            std::fs::read(legacy_saved.join("keep.bin")).expect("legacy kept"),
            b"legacy"
        );
        assert_eq!(
            std::fs::read(old_saved.join("keep.bin")).expect("old profile kept"),
            b"old"
        );
        assert_eq!(
            std::fs::read(verbatim_saved.join("keep.bin")).expect("verbatim-prefixed profile kept"),
            b"verbatim"
        );
    }

    #[tokio::test]
    async fn a_stale_finish_close_does_not_clear_a_new_closing_flow_or_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        coordinator
            .open_window()
            .await
            .expect("open clearance window");
        let window = app
            .get_webview_window(CLEARANCE_WINDOW_LABEL)
            .expect("clearance window is registered");
        let verify_url = url("http://127.0.0.1:48777/");
        let (window_id, old_close_id) = {
            let mut runtime = coordinator.lock_runtime();
            let window_id = runtime
                .open_window
                .as_ref()
                .expect("clearance window is open")
                .id;
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            (window_id, runtime.closing_owner.expect("closing owner"))
        };
        let old_task = {
            let coordinator = Arc::clone(&coordinator);
            let window = window.clone();
            tauri::async_runtime::spawn(async move {
                coordinator
                    .finish_close(window, verify_url, old_close_id, window_id)
                    .await;
            })
        };

        apply_http_route(&coordinator);
        wait_for_condition(
            || {
                let runtime = coordinator.lock_runtime();
                runtime.machine.status().state == ClearanceState::Idle
                    && !runtime.closing
                    && runtime.closing_owner.is_none()
            },
            "the route switch to clear the old closing flow",
        )
        .await;
        coordinator.on_destroyed(window_id);

        let new_close_id = {
            let mut runtime = coordinator.lock_runtime();
            runtime
                .machine
                .challenge_received(url("http://127.0.0.1:48777/articles/42"));
            let plan = match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            };
            let route_generation = runtime.route_generation;
            let window_id = runtime.register_window_for_open(route_generation);
            let status = runtime
                .window_opened(window_id, plan, Box::new(TestWindow::new(999)))
                .expect("new route window opens");
            assert_eq!(status.state, ClearanceState::Verifying);
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            runtime.closing_owner.expect("new closing owner")
        };
        assert_ne!(new_close_id, old_close_id);

        old_task.await.expect("old finish_close task finishes");
        let runtime = coordinator.lock_runtime();
        assert!(
            runtime.closing,
            "the stale flow must not clear the new closing flag"
        );
        assert_eq!(runtime.closing_owner, Some(new_close_id));
        assert_eq!(
            runtime.machine.status().state,
            ClearanceState::Verifying,
            "the stale flow must not overwrite the new route's state"
        );
    }

    async fn assert_settings_save_still_waiting(
        wait: &mut tokio::task::JoinHandle<()>,
        message: &str,
    ) {
        assert!(
            tokio::time::timeout(Duration::from_millis(80), &mut *wait)
                .await
                .is_err(),
            "{message}"
        );
    }

    #[tokio::test]
    async fn finish_settings_save_waits_for_a_window_that_became_stale_while_building() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let route_generation = coordinator.lock_runtime().route_generation;
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (stale_window, window_id) = match coordinator.open_window_in_order_at(
            plan,
            route_generation,
            |window_id| {
                let _ = apply_http_route(&coordinator);
                Ok(TestWindow::new(window_id))
            },
            |_| Ok(()),
        ) {
            Err(OpenWindowFailure::RouteChanged(Some(window))) => {
                let id = window.id;
                (window, id)
            }
            _ => panic!("expected the stale building window to be discarded"),
        };

        let mut wait = tokio::spawn({
            let coordinator = Arc::clone(&coordinator);
            async move {
                coordinator.finish_settings_save().await;
            }
        });
        assert_settings_save_still_waiting(
            &mut wait,
            "the save wait must not finish before the stale building window disappears",
        )
        .await;
        stale_window
            .destroy()
            .expect("the stale window is discarded");
        coordinator.on_destroyed(window_id);
        tokio::time::timeout(Duration::from_secs(1), &mut wait)
            .await
            .expect("the save wait must finish after the window disappears")
            .expect("save wait task");
    }

    #[tokio::test]
    async fn finish_settings_save_waits_after_the_watcher_took_the_window_handle() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |id| Ok(TestWindow::new(id)), |_| Ok(()))
            .expect("the clearance window opens");
        let after = apply_http_route(&coordinator);
        wait_for_condition(
            || {
                let runtime = coordinator.lock_runtime();
                runtime.route_generation == after && runtime.open_window.is_none()
            },
            "the watcher to take the old window handle",
        )
        .await;
        assert_eq!(
            window.destroys(),
            1,
            "the watcher must already have requested destruction"
        );

        let mut wait = tokio::spawn({
            let coordinator = Arc::clone(&coordinator);
            async move {
                coordinator.finish_settings_save().await;
            }
        });
        assert_settings_save_still_waiting(
            &mut wait,
            "the save wait must still wait after the watcher took the handle",
        )
        .await;
        coordinator.on_destroyed(window_id);
        tokio::time::timeout(Duration::from_secs(1), &mut wait)
            .await
            .expect("the save wait must finish after the window disappears")
            .expect("save wait task");
    }

    #[tokio::test]
    async fn finish_settings_save_waits_for_a_hidden_window_being_closed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        coordinator
            .open_window()
            .await
            .expect("open clearance window");
        let window = app
            .get_webview_window(CLEARANCE_WINDOW_LABEL)
            .expect("clearance window is registered");
        let (window_id, close_id) = {
            let mut runtime = coordinator.lock_runtime();
            let window_id = runtime
                .open_window
                .as_ref()
                .expect("clearance window is open")
                .id;
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            (window_id, runtime.closing_owner.expect("closing owner"))
        };
        window.hide().expect("hide the closing window");
        let verify_url = url("http://127.0.0.1:48777/");
        let finish_task = {
            let coordinator = Arc::clone(&coordinator);
            let window = window.clone();
            tokio::spawn(async move {
                coordinator
                    .finish_close(window, verify_url, close_id, window_id)
                    .await;
            })
        };
        let _ = apply_http_route(&coordinator);

        let mut wait = tokio::spawn({
            let coordinator = Arc::clone(&coordinator);
            async move {
                coordinator.finish_settings_save().await;
            }
        });
        assert_settings_save_still_waiting(
            &mut wait,
            "the save wait must wait for the hidden closing window",
        )
        .await;
        coordinator.on_destroyed(window_id);
        tokio::time::timeout(Duration::from_secs(1), &mut wait)
            .await
            .expect("the save wait must finish after the hidden window disappears")
            .expect("save wait task");
        tokio::time::timeout(Duration::from_secs(1), finish_task)
            .await
            .expect("the closing flow must finish after the window disappears")
            .expect("finish_close task");
    }

    #[tokio::test]
    async fn finish_settings_save_returns_at_the_deadline_when_a_window_never_disappears() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (window_id, window) = coordinator
            .open_window_in_order(plan, |id| Ok(TestWindow::new(id)), |_| Ok(()))
            .expect("the clearance window opens");
        let _ = apply_http_route(&coordinator);
        coordinator.sync_route_now().await;
        assert_eq!(window.destroys(), 1);

        let started = std::time::Instant::now();
        coordinator.finish_settings_save().await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= WINDOW_GONE_TIMEOUT - Duration::from_millis(200),
            "the save wait returned before the window-gone deadline: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "the save wait exceeded the window-gone deadline: {elapsed:?}"
        );
        coordinator.on_destroyed(window_id);
    }

    #[tokio::test]
    async fn a_failed_build_does_not_leave_a_window_record_for_the_next_route_save() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (_app, coordinator) = mock_route_coordinator(temp.path());
        let plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let route_generation = coordinator.lock_runtime().route_generation;
        let result = coordinator.open_window_in_order_at(
            plan,
            route_generation,
            |_window_id: u64| -> Result<TestWindow, String> {
                Err("simulated build failure".to_string())
            },
            |_| Ok(()),
        );
        assert!(result.is_err());
        {
            let runtime = coordinator.lock_runtime();
            assert!(runtime.open_window.is_none());
            assert!(
                runtime.tracked_windows.is_empty(),
                "a failed build has no native window and must not leave a record"
            );
        }
        let _ = apply_http_route(&coordinator);
        tokio::time::timeout(
            Duration::from_millis(100),
            coordinator.finish_settings_save(),
        )
        .await
        .expect("a failed build must not delay the next route save");
    }

    #[tokio::test]
    async fn finish_settings_save_leaves_the_window_untouched_when_the_route_did_not_change() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        coordinator
            .open_window()
            .await
            .expect("open clearance window");
        let window_id = {
            let runtime = coordinator.lock_runtime();
            let window = runtime.open_window.as_ref().expect("open window");
            assert!(window.handle.is_some());
            window.id
        };
        tokio::time::timeout(
            Duration::from_millis(100),
            coordinator.finish_settings_save(),
        )
        .await
        .expect("an unchanged route save must not wait");
        {
            let runtime = coordinator.lock_runtime();
            assert!(runtime.is_current_window(window_id));
            assert!(runtime
                .open_window
                .as_ref()
                .is_some_and(|window| window.handle.is_some()));
            assert_eq!(runtime.machine.status().state, ClearanceState::Verifying);
        }
        assert!(app.get_webview_window(CLEARANCE_WINDOW_LABEL).is_some());

        let close_id = {
            let mut runtime = coordinator.lock_runtime();
            assert!(matches!(
                runtime.begin_close(),
                CloseRequest::HideAndObserve { .. }
            ));
            runtime.closing_owner.expect("closing owner")
        };
        tokio::time::timeout(
            Duration::from_millis(100),
            coordinator.finish_settings_save(),
        )
        .await
        .expect("an unchanged route save must not wait while a window is closing");
        {
            let runtime = coordinator.lock_runtime();
            assert!(runtime.closing);
            assert_eq!(runtime.closing_owner, Some(close_id));
            assert!(runtime.open_window.is_none());
        }
        coordinator.on_destroyed(window_id);
    }

    #[tokio::test]
    async fn finish_settings_save_waits_only_for_older_generation_windows() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let old_plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (old_id, old_window) = coordinator
            .open_window_in_order(old_plan, |id| Ok(TestWindow::new(id)), |_| Ok(()))
            .expect("the old route window opens");
        let _ = apply_http_route(&coordinator);
        coordinator.sync_route_now().await;
        assert_eq!(old_window.destroys(), 1);

        let new_plan = {
            let mut runtime = coordinator.lock_runtime();
            match runtime.machine.begin_open() {
                OpenPlan::Create(window) => window,
                other => panic!("expected Create, got {other:?}"),
            }
        };
        let (new_id, new_window) = coordinator
            .open_window_in_order(new_plan, |id| Ok(TestWindow::new(id)), |_| Ok(()))
            .expect("the new route window opens");
        assert_ne!(new_id, old_id);
        assert_eq!(coordinator.status().state, ClearanceState::Verifying);
        assert!(coordinator.lock_runtime().is_current_window(new_id));

        let mut wait = tokio::spawn({
            let coordinator = Arc::clone(&coordinator);
            async move {
                coordinator.finish_settings_save().await;
            }
        });
        assert_settings_save_still_waiting(
            &mut wait,
            "the save wait must not be fooled by a newer window with the same label",
        )
        .await;
        coordinator.on_destroyed(old_id);
        tokio::time::timeout(Duration::from_secs(1), &mut wait)
            .await
            .expect("the save wait must finish when only the older window disappears")
            .expect("save wait task");
        assert_eq!(
            new_window.destroys(),
            0,
            "the new route window must not be destroyed by the old route wait"
        );
        let runtime = coordinator.lock_runtime();
        assert!(runtime.is_current_window(new_id));
        assert_eq!(runtime.machine.status().state, ClearanceState::Verifying);
    }

    #[test]
    fn stale_route_window_navigation_is_rejected_and_current_route_is_allowed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (app, coordinator) = mock_route_coordinator(temp.path());
        coordinator.attach_app(app.handle().clone());
        let site = url("http://127.0.0.1:48777/articles/42");
        let site_origin = origin("http://127.0.0.1:48777/");
        assert!(coordinator.navigation_is_allowed(&site, &site_origin, 0));
        let new_generation = apply_http_route(&coordinator);
        assert_eq!(new_generation, 1);
        assert!(
            !coordinator.navigation_is_allowed(&site, &site_origin, 0),
            "a window built for the previous route generation must reject navigation"
        );
        assert!(
            coordinator.navigation_is_allowed(&site, &site_origin, new_generation),
            "a window built for the current route generation must allow navigation"
        );
        assert!(
            !coordinator.navigation_is_allowed(
                &url("http://127.0.0.1:48778/articles/42"),
                &site_origin,
                new_generation,
            ),
            "the origin allowlist still applies to current generation windows"
        );
    }
}
