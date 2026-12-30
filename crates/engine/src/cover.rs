//! 표지 저장소와 표지 요청 조율.
//!
//! 표지는 데이터 루트 아래 `covers/<Article id>`에 원자적으로 저장한다. 화면은
//! 작품 번호만 넘기고 주소나 경로를 정하지 못하며, 작업 없이도
//! [`DownloaderEngine::cover`](crate::DownloaderEngine::cover)로 같은 저장소를
//! 읽고 받을 수 있다.
//!
//! 저장된 파일 읽기는 네트워크 요청 자리(세마포어)를 쓰지 않으므로 느린 표지
//! 두 개를 받는 중에도 곧바로 끝난다. 네트워크 요청은 앱 전체에서 두 개를
//! 넘지 않으며 같은 작품의 진행 중 요청은 하나로 합쳐진다. 받기 작업은 기다리던
//! 쪽이 사라져도 스스로 끝까지 받아 저장하고 진행 중 상태와 요청 자리를
//! 정리하며, 엔진이 종료될 때만 취소된다.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use tokio::sync::{watch, Semaphore};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use url::Url;

use crate::engine::ActiveDbOps;
use crate::error::{EngineError, ErrorCode};
use crate::transport::{SiteRequest, SiteTransport};

/// 데이터 루트 아래 표지 폴더 이름.
const COVERS_DIR_NAME: &str = "covers";
/// 응답 하나와 저장 파일 하나에 허용하는 최대 표지 바이트 수(10 MiB).
const MAX_COVER_BYTES: usize = 10 * 1024 * 1024;
/// 표지 네트워크 요청의 앱 전체 동시 실행 수.
const MAX_CONCURRENT_COVER_FETCHES: usize = 2;
/// 표지를 받지 못한 뒤 다시 요청할 수 있을 때까지의 시간.
const COVER_FAILURE_RETRY_DELAY: Duration = Duration::from_secs(60);

/// 표지 응답으로 허용하는 이미지 형식.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverFormat {
    Jpeg,
    Png,
    Gif,
    WebP,
    Avif,
}

impl CoverFormat {
    /// 바이트 앞부분의 이미지 서명으로 형식을 알아낸다.
    fn detect(bytes: &[u8]) -> Option<Self> {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
        const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
        if bytes.starts_with(PNG) {
            return Some(Self::Png);
        }
        if bytes.starts_with(JPEG) {
            return Some(Self::Jpeg);
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return Some(Self::Gif);
        }
        if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return Some(Self::WebP);
        }
        if bytes.len() >= 12
            && &bytes[4..8] == b"ftyp"
            && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
        {
            return Some(Self::Avif);
        }
        None
    }

    /// `data:` URL에 쓸 MIME 형식.
    fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
            Self::Avif => "image/avif",
        }
    }
}

/// 검증을 통과한 표지 이미지 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverImage {
    pub format: CoverFormat,
    pub bytes: Vec<u8>,
}

impl CoverImage {
    /// 화면의 `<img src>`에 그대로 넣을 수 있는 data URL.
    pub fn data_url(&self) -> String {
        format!(
            "data:{};base64,{}",
            self.format.mime_type(),
            base64::engine::general_purpose::STANDARD.encode(&self.bytes)
        )
    }
}

type CoverResult = Result<CoverImage, EngineError>;
type CoverWatch = watch::Receiver<Option<CoverResult>>;

struct Flight {
    result_tx: watch::Sender<Option<CoverResult>>,
    result_rx: CoverWatch,
    abort: Mutex<Option<AbortHandle>>,
}

impl Flight {
    fn cancel(&self) {
        self.result_tx
            .send_replace(Some(Err(cover_cancelled_error())));
        if let Some(abort) = self
            .abort
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            abort.abort();
        }
    }
}

#[derive(Default)]
struct CoverState {
    in_flight: HashMap<u64, Arc<Flight>>,
    failures: HashMap<u64, Instant>,
}

/// 표지 저장소와 진행 중 요청을 조율한다.
pub(crate) struct CoverService {
    covers_dir: PathBuf,
    transport: Arc<dyn SiteTransport>,
    stopping: AtomicBool,
    next_temp: AtomicU64,
    writes: Arc<ActiveDbOps>,
    state: Mutex<CoverState>,
    permits: Arc<Semaphore>,
}

impl CoverService {
    pub(crate) fn new(
        data_root: &Path,
        writes: Arc<ActiveDbOps>,
        transport: Arc<dyn SiteTransport>,
    ) -> Arc<Self> {
        Arc::new(Self {
            covers_dir: data_root.join(COVERS_DIR_NAME),
            transport,
            stopping: AtomicBool::new(false),
            next_temp: AtomicU64::new(0),
            writes,
            state: Mutex::new(CoverState::default()),
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_COVER_FETCHES)),
        })
    }

    fn lock_state(&self) -> MutexGuard<'_, CoverState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn path(&self, article_id: u64) -> PathBuf {
        self.covers_dir.join(article_id.to_string())
    }

    /// 저장된 표지를 먼저 읽고, 없으면 진행 중 요청에 합류하거나 새 요청을
    /// 시작한다. 저장 파일 읽기는 세마포어를 쓰지 않는다.
    pub(crate) async fn get(self: &Arc<Self>, article_id: u64, cover_url: &Url) -> CoverResult {
        if let Some(image) = self.read_saved(article_id).await? {
            return Ok(image);
        }
        let mut receiver = self.join_or_start(article_id, cover_url.clone())?;
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            if receiver.changed().await.is_err() {
                return Err(cover_cancelled_error());
            }
        }
    }

    /// 저장된 표지만 읽는다. 네트워크와 진행 중 요청, 동시 요청 자리를 쓰지
    /// 않으며 읽기 실패나 잘못된 파일은 없다고 본다.
    pub(crate) async fn read_stored(self: &Arc<Self>, article_id: u64) -> Option<CoverImage> {
        self.read_saved(article_id).await.ok().flatten()
    }

    fn join_or_start(
        self: &Arc<Self>,
        article_id: u64,
        cover_url: Url,
    ) -> Result<CoverWatch, EngineError> {
        let mut state = self.lock_state();
        if self.stopping.load(Ordering::SeqCst) {
            return Err(cover_shutdown_error());
        }
        if let Some(flight) = state.in_flight.get(&article_id).cloned() {
            return Ok(flight.result_rx.clone());
        }
        let now = Instant::now();
        if let Some(failed_at) = state.failures.get(&article_id) {
            if now.duration_since(*failed_at) < COVER_FAILURE_RETRY_DELAY {
                return Err(EngineError::new(
                    ErrorCode::NetworkError,
                    format!(
                        "The cover for Article {article_id} was not available recently; retrying is delayed."
                    ),
                ));
            }
        }

        let (result_tx, result_rx) = watch::channel(None);
        let flight = Arc::new(Flight {
            result_tx,
            result_rx: result_rx.clone(),
            abort: Mutex::new(None),
        });
        state.in_flight.insert(article_id, Arc::clone(&flight));
        let service = Arc::clone(self);
        let task_flight = Arc::clone(&flight);
        let handle = tokio::runtime::Handle::current().spawn(async move {
            run_flight(service, article_id, cover_url, task_flight).await;
        });
        *flight
            .abort
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle.abort_handle());
        drop(state);

        Ok(result_rx)
    }

    async fn read_saved(&self, article_id: u64) -> Result<Option<CoverImage>, EngineError> {
        let path = self.path(article_id);
        let read_path = path.clone();
        let bytes = tokio::task::spawn_blocking(move || match fs::read(&read_path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(cover_io_error(article_id, "read", &read_path, error)),
        })
        .await
        .map_err(|error| {
            EngineError::new(
                ErrorCode::IoError,
                format!("The cover read worker for Article {article_id} did not finish: {error}"),
            )
        })??;
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        Ok(Some(cover_from_bytes(article_id, bytes)?))
    }

    async fn write_saved(
        self: &Arc<Self>,
        article_id: u64,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let service = Arc::clone(self);
        let final_path = self.path(article_id);
        let temp_path = self.covers_dir.join(format!(
            ".cover-{article_id}-{}-{}-{}.part",
            std::process::id(),
            self.next_temp.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let bytes = bytes.to_vec();
        let guard = self.writes.enter();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            write_cover_file(
                &service,
                article_id,
                &service.covers_dir,
                &final_path,
                &temp_path,
                &bytes,
            )
        })
        .await
        .map_err(|error| {
            EngineError::new(
                ErrorCode::IoError,
                format!("The cover write worker for Article {article_id} did not finish: {error}"),
            )
        })?
    }

    /// 엔진 종료가 시작됐다. 진행 중 요청을 즉시 취소한다. 이미 시작한 파일
    /// 쓰기는 엔진의 `file_ops`가 끝날 때까지 기다린다.
    pub(crate) fn begin_shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let flights = {
            let mut state = self.lock_state();
            std::mem::take(&mut state.in_flight)
        };
        for flight in flights.values() {
            flight.cancel();
        }
    }
}

async fn run_flight(
    service: Arc<CoverService>,
    article_id: u64,
    cover_url: Url,
    flight: Arc<Flight>,
) {
    let outcome = service.fetch_and_store(article_id, &cover_url).await;
    {
        let mut state = service.lock_state();
        if outcome.is_ok() {
            state.failures.remove(&article_id);
        } else {
            state.failures.insert(article_id, Instant::now());
        }
        if state
            .in_flight
            .get(&article_id)
            .is_some_and(|current| Arc::ptr_eq(current, &flight))
        {
            state.in_flight.remove(&article_id);
        }
    }
    flight.result_tx.send_replace(Some(outcome));
}

impl CoverService {
    async fn fetch_and_store(self: &Arc<Self>, article_id: u64, cover_url: &Url) -> CoverResult {
        // 첫 읽기와 요청 등록 사이에 다른 요청이 저장을 마쳤을 수 있다.
        if let Some(image) = self.read_saved(article_id).await? {
            return Ok(image);
        }
        let _permit = match self.permits.acquire().await {
            Ok(permit) => permit,
            Err(_) => return Err(cover_cancelled_error()),
        };
        let request = SiteRequest::slide(cover_url.clone());
        let outcome = self.transport.fetch_cover(request, MAX_COVER_BYTES).await;
        let response = match outcome.result {
            Ok(response) => response,
            Err(error) => {
                return Err(error.into_engine_error(&format!("cover for Article {article_id}")));
            }
        };
        let image = cover_from_bytes(article_id, response.bytes)?;
        self.write_saved(article_id, &image.bytes).await?;
        Ok(image)
    }
}

fn cover_from_bytes(article_id: u64, bytes: Vec<u8>) -> Result<CoverImage, EngineError> {
    if bytes.len() > MAX_COVER_BYTES {
        return Err(EngineError::new(
            ErrorCode::UnexpectedContent,
            format!("The cover for Article {article_id} exceeds the {MAX_COVER_BYTES}-byte limit."),
        ));
    }
    let Some(format) = CoverFormat::detect(&bytes) else {
        return Err(EngineError::new(
            ErrorCode::UnexpectedContent,
            format!(
                "The cover for Article {article_id} is not a JPEG, PNG, GIF, WebP, or AVIF image."
            ),
        ));
    };
    Ok(CoverImage { format, bytes })
}

fn write_cover_file(
    service: &CoverService,
    article_id: u64,
    covers_dir: &Path,
    final_path: &Path,
    temp_path: &Path,
    bytes: &[u8],
) -> Result<(), EngineError> {
    if service.stopping.load(Ordering::SeqCst) {
        return Err(cover_shutdown_error());
    }
    fs::create_dir_all(covers_dir).map_err(|error| {
        cover_io_error(article_id, "create the cover folder", covers_dir, error)
    })?;
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(temp_path);
        return Err(cover_io_error(article_id, "write", temp_path, error));
    }
    if let Err(error) = fs::rename(temp_path, final_path) {
        let _ = fs::remove_file(temp_path);
        return Err(cover_io_error(article_id, "save", final_path, error));
    }
    Ok(())
}

fn cover_io_error(
    article_id: u64,
    action: &str,
    path: &Path,
    error: std::io::Error,
) -> EngineError {
    EngineError::new(
        ErrorCode::IoError,
        format!(
            "Could not {action} the cover for Article {article_id} at {}: {error}",
            path.display()
        ),
    )
    .with_path(path.to_string_lossy().into_owned())
}

fn cover_cancelled_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The cover request was cancelled before it finished.",
    )
}

fn cover_shutdown_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The cover store is shutting down.",
    )
}
