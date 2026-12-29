//! Windows 휴지통으로 결과물을 보내는 작은 경계.
//!
//! 제품 코드는 [`WindowsTrashBin`]을 쓴다. 시험은 [`TrashBin`]을 주입해
//! 휴지통을 쓸 수 없는 경우와 이동이 실패하는 경우를 흉내 낸다.

use std::path::{Path, PathBuf};

use crate::error::EngineError;

/// 결과물 하나를 Windows 휴지통으로 보내는 경계.
pub trait TrashBin: Send + Sync {
    /// 경로 하나를 Windows 휴지통으로 보낸다.
    ///
    /// 휴지통으로 보낼 수 없으면 [`ErrorCode::TrashUnavailable`], 그 밖의
    /// 이동 실패는 [`ErrorCode::IoError`]를 돌려준다. 이미 없는 경로는 이미
    /// 삭제된 것으로 보고 성공으로 본다.
    fn recycle(&self, path: &Path) -> Result<(), EngineError>;
}

/// Windows `IFileOperation`으로 경로를 휴지통으로 보내는 기본 구현.
pub struct WindowsTrashBin;

impl TrashBin for WindowsTrashBin {
    fn recycle(&self, path: &Path) -> Result<(), EngineError> {
        #[cfg(windows)]
        {
            windows_trash::recycle(path)
        }
        #[cfg(not(windows))]
        {
            use crate::error::ErrorCode;

            let _ = path;
            Err(EngineError::new(
                ErrorCode::TrashUnavailable,
                "Moving files to the Recycle Bin is only available on Windows.",
            ))
        }
    }
}

/// 시작 시 남은 휴지통 안전 링크를 정리하거나 되돌린다.
///
/// 현재 작업 목록과 **Completed History**가 기록한 `.cbz` 경로에서 이 앱이
/// 정한 결정적 링크 이름만 본다. 원본이 있으면 같은 파일을 가리키는 링크만
/// 지우고, 원본이 없으면 링크를 원래 이름으로 되돌린다.
pub(crate) fn recover_leftover_links(paths: &[PathBuf]) {
    #[cfg(windows)]
    windows_trash::recover_leftover_links(paths);
    #[cfg(not(windows))]
    let _ = paths;
}

#[cfg(windows)]
mod windows_trash {
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::thread;

    use windows::core::{implement, IUnknown, Ref, PCWSTR};
    use windows::Win32::Foundation::{E_ABORT, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IBindCtx, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
        IShellItem, SHCreateItemFromParsingName, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        TSF_DELETE_RECYCLE_IF_POSSIBLE,
    };

    use crate::error::{EngineError, ErrorCode};
    use crate::naming;

    const TRASH_LINK_SUFFIX: &str = ".hentaipaw-trash-link";
    const SHORT_TRASH_LINK_PREFIX: &str = ".hptl-";

    fn io_error(message: impl Into<String>, path: &Path) -> EngineError {
        EngineError::new(ErrorCode::IoError, message).with_path(path.to_string_lossy())
    }

    fn trash_unavailable(message: impl Into<String>, path: &Path) -> EngineError {
        EngineError::new(ErrorCode::TrashUnavailable, message).with_path(path.to_string_lossy())
    }

    /// `PreDeleteItem`이 받은 플래그가 이 항목을 휴지통으로 보낸다고 알리는지.
    fn predelete_allows_recycle(dwflags: u32) -> bool {
        dwflags & (TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32) != 0
    }

    fn link_path_hash(path: &Path) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for unit in naming::path_key(path).encode_utf16() {
            hash ^= u64::from(unit);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// 대상 파일 옆에 만들 안전 하드 링크 경로. 경로 예산을 넘지 않는 이름만
    /// 돌려주며, 읽기 쉬운 이름이 예산을 넘으면 결정적 해시 이름을 쓴다.
    fn link_path_for(target: &Path) -> Option<PathBuf> {
        let parent = target.parent()?;
        let name = target.file_name()?.to_string_lossy();
        let readable = parent.join(format!("{name}{TRASH_LINK_SUFFIX}"));
        if naming::path_units(&readable) <= naming::MAX_ABSOLUTE_PATH_UTF16 {
            return Some(readable);
        }
        let short = parent.join(format!(
            "{SHORT_TRASH_LINK_PREFIX}{:016x}",
            link_path_hash(target)
        ));
        (naming::path_units(&short) <= naming::MAX_ABSOLUTE_PATH_UTF16).then_some(short)
    }

    fn file_info(path: &Path) -> Option<BY_HANDLE_FILE_INFORMATION> {
        let file = fs::File::open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file은 열린 핸들이고 info는 이 함수가 채우는 출력 구조체다.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
        Some(info)
    }

    fn same_file(left: &Path, right: &Path) -> bool {
        let (Some(left), Some(right)) = (file_info(left), file_info(right)) else {
            return false;
        };
        left.dwVolumeSerialNumber == right.dwVolumeSerialNumber
            && left.nFileIndexHigh == right.nFileIndexHigh
            && left.nFileIndexLow == right.nFileIndexLow
    }

    fn remove_link(link: &Path) -> io::Result<()> {
        match fs::remove_file(link) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn restore_link(link: &Path, target: &Path) -> io::Result<()> {
        match fs::rename(link, target) {
            Ok(()) => Ok(()),
            Err(rename_error) => {
                if let Err(link_error) = fs::hard_link(link, target) {
                    return Err(if link_error.raw_os_error().is_some() {
                        link_error
                    } else {
                        rename_error
                    });
                }
                fs::remove_file(link)?;
                Ok(())
            }
        }
    }

    /// 보내기 전에 같은 폴더에 하드 링크를 하나 만들어 둔다. 폴더는 링크가
    /// 필요 없으므로 `None`이다. 링크를 만들 수 없거나 다른 파일이 이미 그
    /// 이름을 쓰면 보내지 않고 `trash_unavailable`을 돌려준다.
    fn prepare_safety_link(
        target: &Path,
        metadata: &fs::Metadata,
    ) -> Result<Option<PathBuf>, EngineError> {
        if metadata.file_type().is_symlink() {
            return Err(trash_unavailable(
                format!(
                    "{} is a link, so it was not sent to the Recycle Bin.",
                    target.display()
                ),
                target,
            ));
        }
        if metadata.is_dir() {
            return Ok(None);
        }
        if !metadata.is_file() {
            return Err(trash_unavailable(
                format!(
                    "{} is not a regular file or folder, so it was not sent to the Recycle Bin.",
                    target.display()
                ),
                target,
            ));
        }
        let Some(link) = link_path_for(target) else {
            return Err(trash_unavailable(
                format!(
                    "Could not choose a safety hard link name for {} within the path budget; it was not sent to the Recycle Bin.",
                    target.display()
                ),
                target,
            ));
        };
        match fs::symlink_metadata(&link) {
            Ok(existing) => {
                if existing.is_file() && same_file(target, &link) {
                    // 이전 시도가 남긴 같은 파일의 링크를 다시 쓴다.
                    return Ok(Some(link));
                }
                return Err(trash_unavailable(
                    format!(
                        "The safety hard link path {} already belongs to another file; refusing to overwrite it.",
                        link.display()
                    ),
                    target,
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(trash_unavailable(
                    format!(
                        "Could not inspect the safety hard link path {}: {error}",
                        link.display()
                    ),
                    target,
                ));
            }
        }
        match fs::hard_link(target, &link) {
            Ok(()) => Ok(Some(link)),
            Err(error) => {
                if fs::symlink_metadata(&link)
                    .ok()
                    .is_some_and(|existing| existing.is_file() && same_file(target, &link))
                {
                    return Ok(Some(link));
                }
                Err(trash_unavailable(
                    format!(
                        "Could not create a safety hard link at {} ({error}); the file was not sent to the Recycle Bin.",
                        link.display()
                    ),
                    target,
                ))
            }
        }
    }

    #[derive(Default)]
    struct SinkState {
        saw_recycle_flag: AtomicBool,
        refused: AtomicBool,
        delete_items: AtomicU32,
        post_delete_items: AtomicU32,
        recycled_items: AtomicU32,
        last_post_delete_hr: AtomicI32,
    }

    /// `PreDeleteItem`에서 휴지통으로 보낸다는 표시가 있는지 확인하는 진행 싱크.
    ///
    /// Microsoft 문서에 따르면 `PreDeleteItem`이 오류를 돌려주면 그 삭제와
    /// 남은 작업이 취소된다. 셸이 항목을 영구 삭제하려 할 때는
    /// `TSF_DELETE_RECYCLE_IF_POSSIBLE` 표시 없이 호출되므로, 그때 `E_ABORT`로
    /// 삭제를 취소해 영구 삭제를 막는다.
    #[implement(IFileOperationProgressSink)]
    struct DeleteSink {
        state: Arc<SinkState>,
    }

    impl DeleteSink {
        fn new(state: Arc<SinkState>) -> Self {
            Self { state }
        }
    }

    impl IFileOperationProgressSink_Impl for DeleteSink_Impl {
        fn StartOperations(&self) -> windows::core::Result<()> {
            Ok(())
        }

        fn FinishOperations(&self, _hrresult: windows::core::HRESULT) -> windows::core::Result<()> {
            Ok(())
        }

        fn PreRenameItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PostRenameItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrrename: windows::core::HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PreMoveItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PostMoveItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrmove: windows::core::HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PreCopyItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PostCopyItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrcopy: windows::core::HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PreDeleteItem(
            &self,
            dwflags: u32,
            _psiitem: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            self.state.delete_items.fetch_add(1, Ordering::SeqCst);
            if !predelete_allows_recycle(dwflags) {
                self.state.refused.store(true, Ordering::SeqCst);
                Err(E_ABORT.into())
            } else {
                self.state.saw_recycle_flag.store(true, Ordering::SeqCst);
                Ok(())
            }
        }

        fn PostDeleteItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            hrdelete: windows::core::HRESULT,
            psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            self.state.post_delete_items.fetch_add(1, Ordering::SeqCst);
            self.state
                .last_post_delete_hr
                .store(hrdelete.0, Ordering::SeqCst);
            if !psinewlycreated.is_null() {
                self.state.recycled_items.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }

        fn PreNewItem(
            &self,
            _dwflags: u32,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn PostNewItem(
            &self,
            _dwflags: u32,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _psztemplatename: &PCWSTR,
            _dwfileattributes: u32,
            _hrnew: windows::core::HRESULT,
            _psinewitem: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            Ok(())
        }

        fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows::core::Result<()> {
            Ok(())
        }

        fn ResetTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }

        fn PauseTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }

        fn ResumeTimer(&self) -> windows::core::Result<()> {
            Ok(())
        }
    }

    struct ComGuard;

    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: `CoInitializeEx`가 성공한 바로 그 스레드에서만 이 guard가
            // 만들어지고, 이 guard가 떨어질 때 같은 스레드에서 짝을 맞춘다.
            unsafe { CoUninitialize() };
        }
    }

    /// `IFileOperation`은 STA에서만 동작한다. 매 호출을 새 스레드에서 실행해
    /// COM 초기화·해제를 같은 스레드에서 짝지어 남기지 않는다.
    pub(super) fn recycle(path: &Path) -> Result<(), EngineError> {
        let path = path.to_path_buf();
        let worker_path = path.clone();
        let handle = thread::Builder::new()
            .name("hentaipaw-recycle".to_string())
            .spawn(move || recycle_on_sta_thread(&worker_path))
            .map_err(|error| {
                io_error(
                    format!("Could not start the Recycle Bin worker thread: {error}"),
                    &path,
                )
            })?;
        match handle.join() {
            Ok(result) => result,
            Err(_) => Err(EngineError::new(
                ErrorCode::InternalError,
                "The Recycle Bin worker thread panicked.",
            )),
        }
    }

    struct OperationOutcome {
        refused: bool,
        performed: Result<(), windows::core::Error>,
        aborted: bool,
        saw_recycle_flag: bool,
        delete_items: u32,
        post_delete_items: u32,
        recycled_items: u32,
        last_post_delete_hr: i32,
    }

    fn recycle_on_sta_thread(path: &Path) -> Result<(), EngineError> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(io_error(
                    format!(
                        "Could not inspect {} before recycling: {error}",
                        path.display()
                    ),
                    path,
                ));
            }
        };
        let safety_link = prepare_safety_link(path, &metadata)?;
        let outcome = match run_delete_operation(path) {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(link) = &safety_link {
                    if fs::symlink_metadata(path).is_ok() {
                        let _ = remove_link(link);
                    } else {
                        let _ = restore_link(link, path);
                    }
                }
                return Err(error);
            }
        };
        finish_recycle(path, metadata.is_dir(), safety_link.as_deref(), &outcome)
    }

    fn run_delete_operation(path: &Path) -> Result<OperationOutcome, EngineError> {
        // SAFETY: 이 스레드는 방금 만들었고 아직 COM을 초기화하지 않았다.
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if initialized.0 < 0 {
            return Err(io_error(
                format!("Could not initialize COM for the Recycle Bin operation: {initialized:?}"),
                path,
            ));
        }
        let _com = ComGuard;

        // SAFETY: COM은 위에서 STA로 초기화했다.
        let operation: IFileOperation =
            unsafe { CoCreateInstance(&FileOperation, None::<&IUnknown>, CLSCTX_ALL) }.map_err(
                |error| {
                    io_error(
                        format!("Could not create the Windows FileOperation object: {error}"),
                        path,
                    )
                },
            )?;
        // FOF_WANTNUKEWARNING은 영구 삭제 직전에 경고 대화상자를 띄우고
        // FOF_NOCONFIRMATION을 일부 덮어쓴다. 배경 스레드에서 대화상자를
        // 띄우지 않기 위해 쓰지 않고, PreDeleteItem의 플래그로 영구 삭제를 막는다.
        let flags = FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_NOERRORUI
            | FOF_SILENT
            | FOFX_RECYCLEONDELETE
            | FOFX_EARLYFAILURE;
        // SAFETY: flags는 SetOperationFlags가 받는 조합이며 operation은 유효하다.
        unsafe { operation.SetOperationFlags(flags) }.map_err(|error| {
            io_error(
                format!("Could not set the Windows FileOperation flags: {error}"),
                path,
            )
        })?;

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: wide는 NUL로 끝나는 UTF-16 경로이며 호출 동안 살아 있다.
        let item: IShellItem =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }
                .map_err(|error| {
                    io_error(
                        format!(
                            "Could not address {} as a Shell item: {error}",
                            path.display()
                        ),
                        path,
                    )
                })?;
        let state = Arc::new(SinkState::default());
        let sink: IFileOperationProgressSink = DeleteSink::new(Arc::clone(&state)).into();
        // SAFETY: item과 sink는 호출 동안 살아 있고, sink는 이 작업에만 쓴다.
        unsafe { operation.DeleteItem(&item, &sink) }.map_err(|error| {
            io_error(
                format!("Could not declare {} for deletion: {error}", path.display()),
                path,
            )
        })?;
        // SAFETY: STA에서 DeleteItem으로 선언한 작업을 실행한다.
        let performed = unsafe { operation.PerformOperations() };
        let aborted = unsafe { operation.GetAnyOperationsAborted() }
            .map(|value| value.as_bool())
            .unwrap_or(false);

        Ok(OperationOutcome {
            refused: state.refused.load(Ordering::SeqCst),
            performed,
            aborted,
            saw_recycle_flag: state.saw_recycle_flag.load(Ordering::SeqCst),
            delete_items: state.delete_items.load(Ordering::SeqCst),
            post_delete_items: state.post_delete_items.load(Ordering::SeqCst),
            recycled_items: state.recycled_items.load(Ordering::SeqCst),
            last_post_delete_hr: state.last_post_delete_hr.load(Ordering::SeqCst),
        })
    }

    /// `PostDeleteItem`의 새 항목 여부로 성공을 확인하고 안전 링크를 정리한다.
    ///
    /// 새 항목이 없는데 원본이 사라졌으면 영구 삭제된 것이므로, 파일은 안전
    /// 하드 링크를 원래 이름으로 되돌리고 `trash_unavailable`을 돌려준다.
    /// 폴더는 되돌릴 링크가 없으므로 원본이 사라졌다면 절대 성공으로 보지 않는다.
    fn finish_recycle(
        path: &Path,
        is_dir: bool,
        safety_link: Option<&Path>,
        outcome: &OperationOutcome,
    ) -> Result<(), EngineError> {
        let original_exists = match fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(io_error(
                    format!(
                        "Could not verify that {} left its original location: {error}",
                        path.display()
                    ),
                    path,
                ));
            }
        };

        if outcome.recycled_items > 0 {
            if let Some(link) = safety_link {
                if let Err(error) = remove_link(link) {
                    return Err(io_error(
                        format!(
                            "{} was moved to the Recycle Bin, but its safety hard link {} could not be removed: {error}",
                            path.display(),
                            link.display()
                        ),
                        path,
                    ));
                }
            }
            if original_exists {
                return Err(io_error(
                    format!(
                        "{} still exists after Windows reported a completed Recycle Bin move.",
                        path.display()
                    ),
                    path,
                ));
            }
            return Ok(());
        }

        if original_exists {
            if let Some(link) = safety_link {
                let _ = remove_link(link);
            }
            if outcome.refused {
                return Err(trash_unavailable(
                    format!(
                        "Windows would permanently delete {}, so the Recycle Bin move was cancelled.",
                        path.display()
                    ),
                    path,
                ));
            }
            if let Err(error) = &outcome.performed {
                return Err(io_error(
                    format!(
                        "Could not move {} to the Recycle Bin (HRESULT {error:?}).",
                        path.display()
                    ),
                    path,
                ));
            }
            if outcome.aborted {
                return Err(io_error(
                    format!(
                        "The Recycle Bin move of {} was stopped before it completed.",
                        path.display()
                    ),
                    path,
                ));
            }
            if !outcome.saw_recycle_flag
                || outcome.delete_items == 0
                || outcome.post_delete_items == 0
            {
                return Err(trash_unavailable(
                    format!(
                        "Windows did not confirm that {} would be moved to the Recycle Bin.",
                        path.display()
                    ),
                    path,
                ));
            }
            return Err(trash_unavailable(
                format!(
                    "Windows did not add {} to the Recycle Bin (HRESULT 0x{:08X}); the original was kept.",
                    path.display(),
                    outcome.last_post_delete_hr
                ),
                path,
            ));
        }

        // 원본이 사라졌는데 휴지통 항목이 새로 생기지 않았다.
        if !is_dir {
            if let Some(link) = safety_link {
                return match restore_link(link, path) {
                    Ok(()) => Err(trash_unavailable(
                        format!(
                            "Windows permanently deleted {} instead of recycling it. The file was restored from its safety hard link.",
                            path.display()
                        ),
                        path,
                    )),
                    Err(error) => Err(trash_unavailable(
                        format!(
                            "Windows permanently deleted {} instead of recycling it. The safety hard link remains at {}, but the original name could not be restored: {error}",
                            path.display(),
                            link.display()
                        ),
                        path,
                    )),
                };
            }
        } else if let Some(link) = safety_link {
            let _ = remove_link(link);
        }
        Err(trash_unavailable(
            format!(
                "Windows did not create a Recycle Bin item for {} and the original path is gone.",
                path.display()
            ),
            path,
        ))
    }

    /// 시작 시 기록된 `.cbz` 경로의 남은 안전 링크를 정리하거나 되돌린다.
    pub(super) fn recover_leftover_links(paths: &[PathBuf]) {
        for path in paths {
            if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
                continue;
            }
            let Some(link) = link_path_for(path) else {
                continue;
            };
            let Ok(link_metadata) = fs::symlink_metadata(&link) else {
                continue;
            };
            if !link_metadata.is_file() {
                continue;
            }
            match fs::symlink_metadata(path) {
                Ok(_) => {
                    if same_file(path, &link) {
                        if let Err(error) = remove_link(&link) {
                            eprintln!(
                                "HentaiPaw Downloader: could not remove leftover Recycle Bin safety link {}: {error}",
                                link.display()
                            );
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if let Err(error) = restore_link(&link, path) {
                        eprintln!(
                            "HentaiPaw Downloader: could not restore leftover Recycle Bin safety link {} to {}: {error}",
                            link.display(),
                            path.display()
                        );
                    }
                }
                Err(_) => {}
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn predelete_flag_must_say_recycle() {
            assert!(
                predelete_allows_recycle(TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32),
                "TSF_DELETE_RECYCLE_IF_POSSIBLE means the item is being recycled"
            );
            assert!(
                !predelete_allows_recycle(0),
                "a delete without the recycle flag must be vetoed"
            );
            assert!(
                !predelete_allows_recycle(TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 & !0x80),
                "only the documented recycle bit counts"
            );
        }

        #[test]
        fn safety_link_names_respect_the_path_budget() {
            let short = Path::new(r"C:\downloads\book.cbz");
            let link = link_path_for(short).expect("short path has a safety link");
            assert_eq!(
                link.file_name().expect("link file name"),
                "book.cbz.hentaipaw-trash-link"
            );
            assert!(naming::path_units(&link) <= naming::MAX_ABSOLUTE_PATH_UTF16);

            let parent = PathBuf::from(format!(r"C:\{}", "a".repeat(210)));
            let target = parent.join("book.cbz");
            assert!(naming::path_units(&target) <= naming::MAX_ABSOLUTE_PATH_UTF16);
            let fallback = link_path_for(&target).expect("hash fallback still fits");
            assert!(
                fallback
                    .file_name()
                    .expect("fallback name")
                    .to_string_lossy()
                    .starts_with(SHORT_TRASH_LINK_PREFIX),
                "a readable suffix that exceeds the budget uses the deterministic short name"
            );
            assert!(naming::path_units(&fallback) <= naming::MAX_ABSOLUTE_PATH_UTF16);
            assert_eq!(
                fallback,
                link_path_for(&target).expect("same deterministic name")
            );

            let too_long_parent = PathBuf::from(format!(r"C:\{}", "a".repeat(230)));
            let too_long = too_long_parent.join("book.cbz");
            assert!(
                link_path_for(&too_long).is_none(),
                "no safety link name may exceed the path budget"
            );
        }

        #[test]
        fn an_existing_other_file_at_the_link_name_is_not_overwritten() {
            let dir = tempfile::tempdir().expect("temporary directory");
            let target = dir.path().join("book.cbz");
            fs::write(&target, b"the target").expect("write target");
            let link = link_path_for(&target).expect("safety link path");
            fs::write(&link, b"someone else's file").expect("write colliding file");
            let metadata = fs::symlink_metadata(&target).expect("target metadata");

            let error = prepare_safety_link(&target, &metadata)
                .expect_err("an occupied link name must not be overwritten");
            assert_eq!(error.code, ErrorCode::TrashUnavailable, "{error:?}");
            assert_eq!(
                fs::read(&link).expect("read colliding file"),
                b"someone else's file"
            );
            assert_eq!(fs::read(&target).expect("read target"), b"the target");
        }

        #[test]
        fn an_existing_same_file_link_is_reused_and_folders_need_no_link() {
            let dir = tempfile::tempdir().expect("temporary directory");
            let target = dir.path().join("book.cbz");
            fs::write(&target, b"the target").expect("write target");
            let link = link_path_for(&target).expect("safety link path");
            fs::hard_link(&target, &link).expect("create leftover same-file link");
            let metadata = fs::symlink_metadata(&target).expect("target metadata");
            assert_eq!(
                prepare_safety_link(&target, &metadata).expect("reuse the leftover link"),
                Some(link.clone())
            );
            assert_eq!(
                file_info(&target).expect("target file info").nNumberOfLinks,
                2,
                "reusing must not create another link"
            );
            let folder = dir.path().join("folder");
            fs::create_dir(&folder).expect("create folder");
            let folder_metadata = fs::symlink_metadata(&folder).expect("folder metadata");
            assert_eq!(
                prepare_safety_link(&folder, &folder_metadata).expect("folders need no link"),
                None
            );
        }

        #[test]
        fn leftover_links_are_removed_when_the_original_exists_and_restored_when_it_is_gone() {
            let dir = tempfile::tempdir().expect("temporary directory");
            let target = dir.path().join("book.cbz");
            fs::write(&target, b"original bytes").expect("write target");
            let link = link_path_for(&target).expect("safety link path");
            fs::hard_link(&target, &link).expect("leave a link next to the original");

            recover_leftover_links(std::slice::from_ref(&target));
            assert!(target.is_file());
            assert!(
                !link.exists(),
                "a leftover link to the existing original is removed"
            );

            fs::hard_link(&target, &link).expect("leave a link again");
            fs::remove_file(&target).expect("simulate the original disappearing");
            recover_leftover_links(std::slice::from_ref(&target));
            assert!(
                target.is_file(),
                "when the original is gone, its leftover link is restored to the original name"
            );
            assert_eq!(
                fs::read(&target).expect("read restored file"),
                b"original bytes"
            );
            assert!(!link.exists(), "the restored link name is gone");
        }
    }
}
