//! 표지 저장소와 표지 요청 조율.
//!
//! 표지는 데이터 루트 아래 `covers/<Article id>`에 원자적으로 저장한다. 화면은
//! 작품 번호만 넘기고 주소나 경로를 정하지 못하며, 작업 없이도
//! [`DownloaderEngine::cover`](crate::DownloaderEngine::cover)로 같은 저장소를
//! 읽고 받을 수 있다.
//!
//! 저장된 파일 읽기는 네트워크 요청 자리를 쓰지 않으므로 느린 표지 두 개를 받는
//! 중에도 곧바로 끝난다. 네트워크 요청 자리와 표지 2개 상한은 전송 계층이
//! 맡으며, 자리를 기다리는 동안에는 자리를 차지하지 않는다. 표지 요청을 보내지
//! 않고 그 서버의 `429` 대기를 기다려야 하면 기다리지 않고 상태 없는
//! `rate_limited`로 바로 거부하며, 받지 못한 표지로 세지 않는다. 같은 작품의
//! 진행 중 요청은 하나로 합쳐진다. 받기 작업은 기다리던 쪽이 사라져도 스스로
//! 끝까지 받아 저장하고 진행 중 상태와 요청 자리를 정리하며, 엔진이 종료될 때만
//! 취소된다.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use url::Url;

use crate::engine::ActiveDbOps;
use crate::error::{EngineError, ErrorCode, TransportError};
use crate::transport::{SiteRequest, SiteTransport};

/// 데이터 루트 아래 표지 폴더 이름.
const COVERS_DIR_NAME: &str = "covers";
/// 응답 하나와 저장 파일 하나에 허용하는 최대 표지 바이트 수(10 MiB).
const MAX_COVER_BYTES: usize = 10 * 1024 * 1024;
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
    /// 응답 바이트가 허용한 이미지 형식의 틀을 끝까지 갖췄는지 확인한다.
    /// 서명만 있거나 중간에 끊긴 응답은 형식도 인정하지 않는다.
    fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(PNG_SIGNATURE) {
            complete_png(bytes).map(|()| Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            complete_jpeg(bytes).map(|()| Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            complete_gif(bytes).map(|()| Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            complete_webp(bytes).map(|()| Self::WebP)
        } else if bytes.len() >= 12
            && &bytes[4..8] == b"ftyp"
            && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
        {
            complete_avif(bytes).map(|()| Self::Avif)
        } else {
            None
        }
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
    failures: HashMap<u64, CoverFailure>,
}

#[derive(Clone, Copy)]
struct CoverFailure {
    at: Instant,
    route_generation: u64,
}

/// 표지 저장소와 진행 중 요청을 조율한다.
pub(crate) struct CoverService {
    covers_dir: PathBuf,
    transport: Arc<dyn SiteTransport>,
    stopping: AtomicBool,
    next_temp: AtomicU64,
    writes: Arc<ActiveDbOps>,
    state: Mutex<CoverState>,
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
        let current_route = self.transport.generation_status().route_start_generation;
        let now = Instant::now();
        if let Some(failure) = state.failures.get(&article_id).copied() {
            if failure.route_generation == current_route
                && now.duration_since(failure.at) < COVER_FAILURE_RETRY_DELAY
            {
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
    let (mut outcome, mut route_generation) = service.fetch_and_store(article_id, &cover_url).await;
    while outcome.is_err()
        && service.transport.generation_status().route_start_generation != route_generation
    {
        (outcome, route_generation) = service.fetch_and_store(article_id, &cover_url).await;
    }
    {
        let mut state = service.lock_state();
        match &outcome {
            Ok(_) => {
                state.failures.remove(&article_id);
            }
            Err(error) if error.code == ErrorCode::RateLimited && error.status.is_none() => {}
            Err(_) => {
                state.failures.insert(
                    article_id,
                    CoverFailure {
                        at: Instant::now(),
                        route_generation,
                    },
                );
            }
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
    async fn fetch_and_store(
        self: &Arc<Self>,
        article_id: u64,
        cover_url: &Url,
    ) -> (CoverResult, u64) {
        // 첫 읽기와 요청 등록 사이에 다른 요청이 저장을 마쳤을 수 있다.
        let route_generation = self.transport.generation_status().route_start_generation;
        match self.read_saved(article_id).await {
            Ok(Some(image)) => return (Ok(image), route_generation),
            Err(error) => return (Err(error), route_generation),
            Ok(None) => {}
        }
        let request = SiteRequest::slide(cover_url.clone());
        let (result, route_generation) = loop {
            let route_generation = self.transport.generation_status().route_start_generation;
            let outcome = self
                .transport
                .fetch_cover(request.clone(), MAX_COVER_BYTES)
                .await;
            let current_route = self.transport.generation_status().route_start_generation;
            match outcome.result {
                Err(TransportError::NetworkChanged) => continue,
                Err(_) if outcome.generation < current_route => continue,
                result => break (result, route_generation),
            }
        };
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                return (
                    Err(error.into_engine_error(&format!("cover for Article {article_id}"))),
                    route_generation,
                );
            }
        };
        let image = match cover_from_bytes(article_id, response.bytes) {
            Ok(image) => image,
            Err(error) => return (Err(error), route_generation),
        };
        if let Err(error) = self.write_saved(article_id, &image.bytes).await {
            return (Err(error), route_generation);
        }
        (Ok(image), route_generation)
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

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn be(bytes: &[u8], offset: usize, len: usize) -> Option<usize> {
    let mut value = 0usize;
    for &byte in bytes.get(offset..offset.checked_add(len)?)? {
        value = (value << 8) | usize::from(byte);
    }
    Some(value)
}

/// PNG 덩어리를 길이대로 건너뛰어 IEND에 닿는지 본다.
fn complete_png(bytes: &[u8]) -> Option<()> {
    let mut offset = PNG_SIGNATURE.len();
    while offset + 12 <= bytes.len() {
        let end = offset + 12 + be(bytes, offset, 4)?;
        bytes.get(offset..end)?;
        if &bytes[offset + 4..offset + 8] == b"IEND" {
            return Some(());
        }
        offset = end;
    }
    None
}

/// JPEG 세그먼트를 길이대로 건너뛰어 스캔 시작과 그 뒤의 EOI를 찾는다.
fn complete_jpeg(bytes: &[u8]) -> Option<()> {
    let mut offset = 2;
    loop {
        offset = bytes[offset..].iter().position(|&byte| byte == 0xff)? + offset;
        while bytes.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0xd9 {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let end = offset + be(bytes, offset, 2).filter(|&length| length >= 2)?;
        if marker == 0xda {
            return bytes
                .get(end..)?
                .windows(2)
                .any(|pair| pair == [0xff, 0xd9])
                .then_some(());
        }
        bytes.get(offset..end)?;
        offset = end;
    }
}

fn gif_color_table_len(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3usize << (usize::from(packed & 7) + 1)
    }
}

/// GIF 블록을 길이대로 건너뛰어 끝 표시와 그림 블록이 있는지 본다.
fn complete_gif(bytes: &[u8]) -> Option<()> {
    let packed = *bytes.get(10)?;
    let mut offset = 13 + gif_color_table_len(packed);
    let mut image = false;
    loop {
        let introducer = *bytes.get(offset)?;
        offset += 1;
        let (is_image, mut cursor) = match introducer {
            0x3b => return image.then_some(()),
            0x21 => (false, offset + 1),
            0x2c => {
                let packed = *bytes.get(offset + 8)?;
                let next = offset + 9 + gif_color_table_len(packed);
                bytes.get(next)?;
                (true, next + 1)
            }
            _ => return None,
        };
        loop {
            let size = usize::from(*bytes.get(cursor)?);
            cursor += 1;
            if size == 0 {
                break;
            }
            cursor += size;
            bytes.get(cursor - 1)?;
        }
        image |= is_image;
        offset = cursor;
    }
}

/// RIFF가 선언한 길이만큼 바이트가 있고 첫 덩어리의 머리가 있는지 본다.
fn complete_webp(bytes: &[u8]) -> Option<()> {
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let end = 8usize.checked_add(size)?;
    (20..=bytes.len()).contains(&end).then_some(())
}

/// 최상위 상자를 길이대로 건너뛰어 모두 바이트 안에 있고 그림 정보와
/// 데이터 상자가 있는지 본다.
fn complete_avif(bytes: &[u8]) -> Option<()> {
    let mut offset = 0;
    let (mut info, mut data) = (false, false);
    while offset + 8 <= bytes.len() {
        let kind = &bytes[offset + 4..offset + 8];
        let (size, header) = match be(bytes, offset, 4)? {
            0 => (bytes.len() - offset, 8),
            1 => (be(bytes, offset + 8, 8)?, 16),
            size => (size, 8),
        };
        let end = offset.checked_add(size)?;
        if size < header || end > bytes.len() {
            return (info && data).then_some(());
        }
        info |= kind == b"meta" || kind == b"moov";
        data |= kind == b"mdat" && end > offset + header;
        offset = end;
    }
    (info && data).then_some(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    use crate::engine::ActiveDbOps;
    use crate::session::SiteOrigin;
    use crate::transport::{FetchOutcome, ReqwestSiteTransport, SiteResponse, TransportGeneration};
    use async_trait::async_trait;

    const VALID_JPEG: &[u8] = include_bytes!("../tests/fixtures/images/slide.jpg");
    const VALID_PNG: &[u8] = include_bytes!("../tests/fixtures/images/slide.png");
    const VALID_GIF: &[u8] = include_bytes!("../tests/fixtures/images/slide.gif");
    const VALID_WEBP: &[u8] = include_bytes!("../tests/fixtures/images/slide.webp");
    const VALID_AVIF: &[u8] = include_bytes!("../tests/fixtures/images/slide.avif");

    const CASES: [(CoverFormat, &[u8], usize); 5] = [
        (CoverFormat::Jpeg, VALID_JPEG, 3),
        (CoverFormat::Png, VALID_PNG, 8),
        (CoverFormat::Gif, VALID_GIF, 6),
        (CoverFormat::WebP, VALID_WEBP, 12),
        (CoverFormat::Avif, VALID_AVIF, 12),
    ];

    fn test_service(data_root: &Path) -> Arc<CoverService> {
        let origin = SiteOrigin::from_url(
            &Url::parse("http://127.0.0.1:1/").expect("valid loopback origin"),
        )
        .expect("loopback origin");
        let transport = ReqwestSiteTransport::loopback_only(origin).expect("loopback transport");
        CoverService::new(data_root, ActiveDbOps::new(), Arc::new(transport))
    }

    #[test]
    fn formats_accept_complete_images_and_reject_incomplete_ones() {
        for (format, valid, signature_len) in CASES {
            assert_eq!(CoverFormat::detect(valid), Some(format));
            let mut with_trailing = valid.to_vec();
            with_trailing.extend_from_slice(b"trailing");
            assert_eq!(
                CoverFormat::detect(&with_trailing),
                Some(format),
                "{format:?} 말미 바이트"
            );
            for incomplete in [&valid[..signature_len], &valid[..valid.len() / 2]] {
                let error = cover_from_bytes(1, incomplete.to_vec())
                    .expect_err("서명만 있거나 끊긴 응답은 표지가 아니다");
                assert_eq!(error.code, ErrorCode::UnexpectedContent, "{format:?}");
            }
        }
    }

    #[tokio::test]
    async fn final_rename_failure_returns_io_error_and_leaves_no_partial_file() {
        let temp = tempfile::tempdir().expect("temp");
        let service = test_service(temp.path());
        let covers_dir = temp.path().join(COVERS_DIR_NAME);
        let final_path = covers_dir.join("42");
        fs::create_dir_all(final_path.join("blocker")).expect("blocking folder");
        let error = service
            .write_saved(42, VALID_PNG)
            .await
            .expect_err("비어 있지 않은 폴더로 이름을 바꿀 수 없다");
        assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
        assert!(final_path.join("blocker").is_dir());
        let entries: Vec<_> = fs::read_dir(&covers_dir)
            .expect("covers dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(
            entries,
            vec![std::ffi::OsString::from("42")],
            "이름 바꾸기 실패 뒤에 임시 파일이 남지 않는다"
        );
    }

    #[tokio::test]
    async fn write_after_shutdown_starts_is_rejected_without_creating_files() {
        let temp = tempfile::tempdir().expect("temp");
        let service = test_service(temp.path());
        service.begin_shutdown();
        let error = service
            .write_saved(43, VALID_PNG)
            .await
            .expect_err("종료가 시작되면 쓰기를 거부한다");
        assert_eq!(error.code, ErrorCode::InternalError, "{error:?}");
        assert!(!temp.path().join(COVERS_DIR_NAME).exists());
    }

    type ScriptedCoverOutcome = Result<Vec<u8>, TransportError>;

    struct ScriptedCoverTransport {
        route_generation: Arc<AtomicU64>,
        fetch_calls: Arc<AtomicUsize>,
        outcomes: Arc<StdMutex<VecDeque<ScriptedCoverOutcome>>>,
        block_first_fetch: bool,
        entered: watch::Sender<bool>,
        release: watch::Sender<bool>,
    }

    impl ScriptedCoverTransport {
        fn new(outcomes: Vec<ScriptedCoverOutcome>, block_first_fetch: bool) -> Self {
            let (entered, _) = watch::channel(false);
            let (release, _) = watch::channel(false);
            Self {
                route_generation: Arc::new(AtomicU64::new(0)),
                fetch_calls: Arc::new(AtomicUsize::new(0)),
                outcomes: Arc::new(StdMutex::new(VecDeque::from(outcomes))),
                block_first_fetch,
                entered,
                release,
            }
        }
    }

    #[async_trait]
    impl SiteTransport for ScriptedCoverTransport {
        async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
            self.fetch_cover(request, usize::MAX).await
        }

        async fn fetch_cover(&self, request: SiteRequest, _max_body_bytes: usize) -> FetchOutcome {
            let call = self.fetch_calls.fetch_add(1, Ordering::SeqCst);
            self.entered.send_replace(true);
            if self.block_first_fetch && call == 0 {
                let mut release = self.release.subscribe();
                while !*release.borrow_and_update() {
                    if release.changed().await.is_err() {
                        break;
                    }
                }
            }
            let result = self
                .outcomes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pop_front()
                .unwrap_or(Err(TransportError::NotFound))
                .map(|bytes| SiteResponse {
                    bytes,
                    final_url: request.url.clone(),
                    sent_at: Instant::now(),
                });
            FetchOutcome {
                generation: self.route_generation.load(Ordering::SeqCst),
                result,
            }
        }

        fn response_retry_delay(
            &self,
            _retry_index: usize,
            _error: &TransportError,
        ) -> Option<Duration> {
            None
        }

        fn session_generation(&self) -> u64 {
            self.route_generation.load(Ordering::SeqCst)
        }

        fn generation_status(&self) -> TransportGeneration {
            let generation = self.route_generation.load(Ordering::SeqCst);
            TransportGeneration {
                generation,
                route_start_generation: generation,
                has_session: false,
            }
        }

        fn session_changes(&self) -> watch::Receiver<u64> {
            let (_sender, receiver) = watch::channel(0);
            receiver
        }

        fn connection_probe_interval(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn probe(&self, _request: SiteRequest) -> bool {
            false
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn old_route_cover_failure_finishing_after_switch_does_not_delay_the_new_route() {
        let temp = tempfile::tempdir().expect("temp");
        let concrete = Arc::new(ScriptedCoverTransport::new(
            vec![
                Err(TransportError::HttpError { status: 500 }),
                Ok(VALID_PNG.to_vec()),
            ],
            true,
        ));
        let transport: Arc<dyn SiteTransport> = concrete.clone();
        let service = CoverService::new(temp.path(), ActiveDbOps::new(), transport);
        let url = Url::parse("http://127.0.0.1:1/covers/1.webp").expect("cover URL");
        let mut first_result = service
            .join_or_start(1, url.clone())
            .expect("start first flight");
        let mut entered = concrete.entered.subscribe();
        while !*entered.borrow_and_update() {
            entered.changed().await.expect("first fetch enters");
        }
        let state = service.lock_state();
        concrete.release.send_replace(true);
        std::thread::sleep(Duration::from_millis(100));
        concrete.route_generation.store(1, Ordering::SeqCst);
        drop(state);
        while first_result.borrow_and_update().is_none() {
            first_result.changed().await.expect("first flight finishes");
        }
        let second = tokio::time::timeout(Duration::from_secs(2), service.get(1, &url))
            .await
            .expect("new route cover request must not be delayed");
        let image = second.expect("new route cover must be fetched");
        assert_eq!(image.bytes, VALID_PNG);
        assert_eq!(
            concrete.fetch_calls.load(Ordering::SeqCst),
            2,
            "new route must start its own cover fetch"
        );
    }

    #[tokio::test]
    async fn cover_failure_delay_applies_only_to_the_generation_that_recorded_it() {
        let temp = tempfile::tempdir().expect("temp");
        let concrete = Arc::new(ScriptedCoverTransport::new(
            vec![
                Err(TransportError::HttpError { status: 500 }),
                Ok(VALID_PNG.to_vec()),
            ],
            false,
        ));
        concrete.route_generation.store(1, Ordering::SeqCst);
        let transport: Arc<dyn SiteTransport> = concrete.clone();
        let service = CoverService::new(temp.path(), ActiveDbOps::new(), transport);
        let url = Url::parse("http://127.0.0.1:1/covers/2.webp").expect("cover URL");
        let first = service.get(2, &url).await;
        assert!(first.is_err(), "first new-route fetch fails");
        assert_eq!(concrete.fetch_calls.load(Ordering::SeqCst), 1);
        let delayed = tokio::time::timeout(Duration::from_secs(1), service.get(2, &url))
            .await
            .expect("new-route failure keeps the retry delay instead of starting immediately");
        let error = delayed.expect_err("the new route must still be in its failure delay");
        assert_eq!(error.code, ErrorCode::NetworkError);
        assert_eq!(
            concrete.fetch_calls.load(Ordering::SeqCst),
            1,
            "the same route generation must keep its failure delay"
        );
        concrete.route_generation.store(2, Ordering::SeqCst);
        let fetched = service
            .get(2, &url)
            .await
            .expect("a later route generation must not inherit the old failure delay");
        assert_eq!(fetched.bytes, VALID_PNG);
        assert_eq!(concrete.fetch_calls.load(Ordering::SeqCst), 2);
    }
}
