use std::sync::Arc;

use hentaipaw_engine::{
    DownloaderEngine, EngineError, EngineSnapshot, ErrorCode, Language, ListingPage,
    ListingSelection, Settings, SubmissionResult,
};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, FilePath};

use crate::clearance::ClearanceCoordinator;
use crate::clearance_state::ClearanceStatus;
use crate::instance_lock::InstanceLock;
use crate::output;

pub struct AppState {
    pub engine: DownloaderEngine,
    /// Held for the lifetime of the app so no second instance can open the
    /// same data root. Dropped when the process exits.
    pub _instance_lock: InstanceLock,
}

#[tauri::command]
pub async fn submit_text(
    state: State<'_, AppState>,
    input: String,
) -> Result<SubmissionResult, EngineError> {
    let engine = state.engine.clone();
    engine.submit_text(&input).await
}

#[tauri::command]
pub async fn force_redownload(
    state: State<'_, AppState>,
    article_ids: Vec<u64>,
) -> Result<SubmissionResult, EngineError> {
    let engine = state.engine.clone();
    engine.force_redownload(article_ids).await
}

/// 화면이 넘긴 **Listing** 주소 한 쪽을 읽어 **Listing Candidate**를 돌려준다.
///
/// 주소 인식, 사이트 요청, 보류와 취소는 엔진이 맡는다. `request_id`는 화면이
/// 정하며, 같은 요청을 그만둘 때 `cancel_listing`에 그대로 넘긴다. `page`를
/// 주면 그 쪽 번호로 읽고, 주지 않으면 제출한 주소를 그대로 읽는다.
#[tauri::command]
pub async fn load_listing(
    state: State<'_, AppState>,
    url: String,
    request_id: String,
    page: Option<u32>,
) -> Result<ListingPage, EngineError> {
    let engine = state.engine.clone();
    engine.load_listing(&url, &request_id, page).await
}

/// 진행 중이거나 보류를 기다리는 **Listing** 요청을 그만둔다. 아직 등록되지
/// 않은 요청의 취소도 기억해 두었다가 뒤에 온 같은 `request_id`의
/// `load_listing`을 거부한다.
#[tauri::command]
pub async fn cancel_listing(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), EngineError> {
    let engine = state.engine.clone();
    engine.cancel_listing(&request_id);
    Ok(())
}

/// 선택 창에서 고른 **Listing Candidate**를 화면이 보낸 순서대로 추가한다.
///
/// 이미 대기열에 있거나 그사이 완료된 작품은 건너뛰고, 다시 받기로 고른 작품은
/// `Force Re-download`로 추가한다. 반환한 `SubmissionResult`의 `added` 순서가
/// 작업 생성 순서다.
#[tauri::command]
pub async fn add_listing_selection(
    state: State<'_, AppState>,
    articles: Vec<ListingSelection>,
) -> Result<SubmissionResult, EngineError> {
    let engine = state.engine.clone();
    engine.add_listing_selection(articles).await
}

/// 작품 하나의 **Article** 문서를 읽어 언어를 돌려준다.
///
/// 화면은 작품 번호와 요청 ID만 정하며 주소는 엔진이 설정된 사이트로 만든다.
/// 문서에 언어가 없으면 실패가 아니라 `{"kind":"missing"}`이다. 진행 중인
/// 요청은 `cancel_resolve_language`에 같은 `request_id`를 넘겨 그만둔다.
#[tauri::command]
pub async fn resolve_language(
    state: State<'_, AppState>,
    article_id: u64,
    request_id: String,
) -> Result<Language, EngineError> {
    let engine = state.engine.clone();
    engine.resolve_language(article_id, &request_id).await
}

/// 진행 중이거나 보류·요청 제한 대기를 기다리는 언어 알아보기 요청을 그만둔다.
/// 아직 등록되지 않은 요청의 취소도 기억해 두었다가 뒤에 온 같은 `request_id`의
/// `resolve_language`를 거부한다.
#[tauri::command]
pub async fn cancel_resolve_language(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), EngineError> {
    let engine = state.engine.clone();
    engine.cancel_resolve_language(&request_id);
    Ok(())
}

#[tauri::command]
pub fn list_jobs(state: State<'_, AppState>) -> EngineSnapshot {
    state.engine.snapshot()
}

#[tauri::command]
pub async fn pause_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.pause_job(&job_id).await
}

#[tauri::command]
pub async fn resume_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.resume_job(&job_id).await
}

#[tauri::command]
pub async fn cancel_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.cancel_job(&job_id).await
}

#[tauri::command]
pub async fn retry_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.retry_job(&job_id).await
}

#[tauri::command]
pub async fn start_over_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.start_over_job(&job_id).await
}

#[tauri::command]
pub async fn remove_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.remove_job(&job_id).await
}

#[tauri::command]
pub async fn clear_completed_jobs(
    state: State<'_, AppState>,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.clear_completed_jobs().await
}

#[tauri::command]
pub async fn reset_completed_history(state: State<'_, AppState>) -> Result<(), EngineError> {
    let engine = state.engine.clone();
    engine.reset_completed_history().await
}

#[tauri::command]
pub async fn delete_job_files(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.delete_job_files(&job_id).await
}

/// 완료된 작업에 기록된 폴더나 `.cbz` 파일을 Windows 기본 프로그램으로 연다.
/// 기록된 경로의 검증과 여는 동작은 엔진이 맡고, 화면은 작업 id만 지정한다.
#[tauri::command]
pub async fn open_job_output(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<(), EngineError> {
    let engine = state.engine.clone();
    engine
        .open_job_output(&job_id, Arc::new(output::WindowsOutputOpener))
        .await
}

/// 작품 번호만 받아 그 작품의 표지를 읽거나 받아 data URL로 돌려준다.
///
/// 주소와 저장 경로는 엔진이 저장된 작품 정보에서 정하며 화면은 지정하지 못한다.
#[tauri::command]
pub async fn get_cover(state: State<'_, AppState>, article_id: u64) -> Result<String, EngineError> {
    let engine = state.engine.clone();
    engine
        .cover_for_article(article_id)
        .await
        .map(|cover| cover.data_url())
}

/// 저장된 표지만 곧바로 읽어 data URL로 돌려준다.
///
/// 저장된 표지가 없거나 작품 정보를 아직 모르거나 읽을 수 없으면 `null`이다.
/// 네트워크와 표지 요청 자리를 쓰지 않으며 받기 실패로 세지 않는다.
#[tauri::command]
pub async fn get_stored_cover(
    state: State<'_, AppState>,
    article_id: u64,
) -> Result<Option<String>, EngineError> {
    let engine = state.engine.clone();
    Ok(engine
        .stored_cover_for_article(article_id)
        .await
        .map(|cover| cover.data_url()))
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.engine.settings()
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, AppState>,
    clearance: State<'_, Arc<ClearanceCoordinator>>,
    settings: Settings,
) -> Result<Settings, EngineError> {
    let engine = state.engine.clone();
    let clearance = Arc::clone(clearance.inner());
    let saved = engine.update_settings(settings).await?;
    clearance.finish_settings_save().await;
    Ok(saved)
}

/// 저장 폴더와 템플릿으로 예시 작품의 최종 폴더 절대 경로를 돌려준다.
///
/// 실제 저장과 같은 검사·이름 계산을 쓰며 디스크를 읽거나 쓰지 않는다.
/// 거부할 때는 설정 저장과 같은 `EngineError`를 돌려준다.
#[tauri::command]
pub fn preview_output_path(settings: Settings) -> Result<String, EngineError> {
    DownloaderEngine::preview_output_path(&settings).map(|path| path.to_string_lossy().into_owned())
}

fn picker_error(message: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::InternalError, message)
}

/// 폴더 선택 결과를 UI가 받을 문자열로 바꾼다. 사용자 취소(`None`)만
/// `Ok(None)`이며, 경로 변환 실패와 유효하지 않은 Unicode 경로는 오류다.
fn selected_folder(folder: Option<FilePath>) -> Result<Option<String>, EngineError> {
    let Some(folder) = folder else {
        return Ok(None);
    };
    let path = folder.into_path().map_err(|error| {
        picker_error(format!(
            "Could not convert the selected folder path: {error}."
        ))
    })?;
    path.into_os_string().into_string().map(Some).map_err(|_| {
        picker_error("The selected folder path is not valid Unicode and cannot be saved.")
    })
}

/// 대화상자 콜백이 결과를 보내지 않고 사라진 경우를 사용자 취소와 구분한다.
fn finish_picker(
    received: Result<Result<Option<String>, EngineError>, tokio::sync::oneshot::error::RecvError>,
) -> Result<Option<String>, EngineError> {
    match received {
        Ok(selection) => selection,
        Err(_) => Err(picker_error(
            "The folder picker callback was dropped before returning a result.",
        )),
    }
}

/// 네이티브 폴더 선택 창을 열고 선택된 경로를 돌려준다. 사용자가 취소했을
/// 때만 `null`이며, 경로 변환 실패·비유니코드 경로·콜백 유실은 `EngineError`로
/// 거절한다. 선택한 경로를 저장하지는 않는다. 대화상자를 Rust에서 직접 열기
/// 때문에 web view에는 dialog 권한이 필요 없다.
///
/// 참고: rfd 0.18은 네이티브 대화상자 자체의 오류를 `None`으로 바꾸므로
/// (`run(self).ok()`), 창을 열지 못한 실패는 사용자 취소와 구분할 수 없다.
/// 승인된 한계이며 별도 COM 대화상자를 구현하지 않는다.
#[tauri::command]
pub async fn pick_download_root(app: AppHandle) -> Result<Option<String>, EngineError> {
    let (sender, receiver) = tokio::sync::oneshot::channel::<Result<Option<String>, EngineError>>();
    app.dialog()
        .file()
        .set_title("저장 폴더 선택")
        .pick_folder(move |folder| {
            let _ = sender.send(selected_folder(folder));
        });
    finish_picker(receiver.await)
}

/// 현재 Clearance 상태를 돌려준다. 쿠키나 세션 내용은 포함하지 않는다.
#[tauri::command]
pub fn get_clearance_status(clearance: State<'_, Arc<ClearanceCoordinator>>) -> ClearanceStatus {
    clearance.status()
}

/// 인증 창을 열거나 이미 열려 있으면 앞으로 가져온다.
///
/// async 명령이라 동기 명령 스레드(UI 스레드)를 막지 않는다. 데이터 폴더 문제는
/// `io_error`(경로 포함), 창 생성 실패는 `clearance_unavailable`, 그 밖은
/// `internal_error`로 거부하며, 거부할 때 상태는 바뀌지 않는다.
#[tauri::command]
pub async fn open_clearance_window(
    clearance: State<'_, Arc<ClearanceCoordinator>>,
) -> Result<(), EngineError> {
    let clearance = Arc::clone(clearance.inner());
    clearance.open_window().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn cancel_is_the_only_null_picker_result() {
        assert_eq!(
            selected_folder(None).expect("cancel is a normal result"),
            None
        );
    }

    #[test]
    fn a_selected_unicode_path_is_returned_exactly() {
        let path = PathBuf::from(r"C:\사용자\Downloads\작품 폴더");
        assert_eq!(
            selected_folder(Some(FilePath::Path(path.clone()))).expect("valid Unicode path"),
            Some(path.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn an_unconvertible_url_is_an_error_not_a_cancel() {
        let url = url::Url::parse("https://example.com/not-a-folder").expect("valid URL");
        let error = selected_folder(Some(FilePath::Url(url)))
            .expect_err("a non-file URL cannot become a folder path");
        assert_eq!(error.code, ErrorCode::InternalError, "{error:?}");
        assert!(
            error.message.contains("convert the selected folder path"),
            "{}",
            error.message
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_non_unicode_path_is_rejected_without_lossy_conversion() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let non_unicode = PathBuf::from(OsString::from_wide(&[0xD800]));
        let error = selected_folder(Some(FilePath::Path(non_unicode)))
            .expect_err("a non-Unicode path cannot be saved faithfully");
        assert_eq!(error.code, ErrorCode::InternalError, "{error:?}");
        assert!(
            error.message.contains("not valid Unicode"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_dropped_picker_callback_is_an_error_not_a_cancel() {
        let (sender, receiver) =
            tokio::sync::oneshot::channel::<Result<Option<String>, EngineError>>();
        drop(sender);
        let error = finish_picker(receiver.await)
            .expect_err("a dropped callback must not look like a user cancel");
        assert_eq!(error.code, ErrorCode::InternalError, "{error:?}");
        assert!(
            error.message.contains("callback was dropped"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_callback_selection_is_forwarded_to_the_caller() {
        let (sender, receiver) =
            tokio::sync::oneshot::channel::<Result<Option<String>, EngineError>>();
        let picked = PathBuf::from(r"C:\picked\folder");
        sender
            .send(selected_folder(Some(FilePath::Path(picked))))
            .expect("receiver awaits the callback");
        assert_eq!(
            finish_picker(receiver.await).expect("valid selection"),
            Some(r"C:\picked\folder".to_string())
        );
    }

    #[test]
    fn preview_output_path_returns_a_path_under_the_requested_root() {
        let root = PathBuf::from(r"C:\HentaiPaw Preview Root");
        let settings = Settings {
            download_root: root.clone(),
            metadata_sidecars: true,
            output_template: "[{artist}] {title} ({id})".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        };
        let preview = preview_output_path(settings).expect("the example preview resolves");
        let root_text = root.to_string_lossy();
        assert!(preview.starts_with(root_text.as_ref()), "{preview}");
        assert_ne!(preview.as_str(), root_text.as_ref());
    }

    #[test]
    fn preview_output_path_returns_the_cbz_path_only_for_cbz_mode() {
        let root = PathBuf::from(r"C:\HentaiPaw Preview Modes");
        let settings = |output_mode| Settings {
            download_root: root.clone(),
            metadata_sidecars: true,
            output_template: "[{artist}] {title} ({id})".to_string(),
            output_mode,
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        };
        let folder = preview_output_path(settings(hentaipaw_engine::OutputMode::Folder))
            .expect("folder preview resolves");
        let both = preview_output_path(settings(hentaipaw_engine::OutputMode::FolderAndCbz))
            .expect("folderAndCbz preview resolves");
        let archive = preview_output_path(settings(hentaipaw_engine::OutputMode::Cbz))
            .expect("cbz preview resolves");
        assert_eq!(both, folder);
        assert_eq!(archive, format!("{folder}.cbz"));
    }

    #[test]
    fn preview_output_path_rejects_bad_settings_with_the_save_error_codes() {
        let root = PathBuf::from(r"C:\HentaiPaw Preview Errors");
        let settings = |download_root: PathBuf, output_template: &str| Settings {
            download_root,
            metadata_sidecars: true,
            output_template: output_template.to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        };

        let error = preview_output_path(settings(PathBuf::new(), "{id}")).expect_err("empty root");
        assert_eq!(error.code, ErrorCode::DownloadRootNotAbsolute, "{error:?}");

        let error =
            preview_output_path(settings(root.clone(), "{unknown}")).expect_err("unknown token");
        assert_eq!(
            error.code,
            ErrorCode::OutputTemplateUnknownToken,
            "{error:?}"
        );

        let error =
            preview_output_path(settings(root.clone(), "../{id}")).expect_err("traversal segment");
        assert_eq!(
            error.code,
            ErrorCode::OutputTemplateInvalidPath,
            "{error:?}"
        );
    }
}
