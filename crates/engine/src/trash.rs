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
///
/// 파일을 보내기 전에는 앱 데이터 폴더의 휴지통 기록 파일에 대상을 적는다.
#[derive(Debug, Clone)]
pub struct WindowsTrashBin {
    data_root: PathBuf,
}

impl WindowsTrashBin {
    /// `data_root`는 휴지통 기록 파일을 두는 앱 데이터 폴더다.
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
        }
    }
}

impl TrashBin for WindowsTrashBin {
    fn recycle(&self, path: &Path) -> Result<(), EngineError> {
        #[cfg(windows)]
        {
            windows_trash::recycle(path, &self.data_root)
        }
        #[cfg(not(windows))]
        {
            use crate::error::ErrorCode;

            let _ = path;
            let _ = &self.data_root;
            Err(EngineError::new(
                ErrorCode::TrashUnavailable,
                "Moving files to the Recycle Bin is only available on Windows.",
            ))
        }
    }
}

#[cfg(windows)]
mod windows_trash {
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::thread;

    use windows::core::{implement, IUnknown, Ref, PCWSTR};
    use windows::Win32::Foundation::E_ABORT;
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
    use crate::trash_journal::{
        check_safety_link_path, ensure_safety_link, file_identity, remove_link, restore_link,
        trash_journal_path, TrashJournal,
    };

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

    #[derive(Default)]
    struct SinkState {
        saw_recycle_flag: AtomicBool,
        refused: AtomicBool,
        delete_items: AtomicU32,
        post_delete_items: AtomicU32,
        recycled_items: AtomicU32,
        last_post_delete_hr: AtomicI32,
        journal: Option<Arc<TrashJournal>>,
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
                // 새 휴지통 항목을 확인한 즉시 기록 단계를 바꿔, 링크만 남은 채
                // 프로세스가 멈춰도 다음 시작이 파일을 되살리지 않게 한다.
                if let Some(journal) = &self.state.journal {
                    let _ = journal.mark_recycled();
                }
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
    pub(super) fn recycle(path: &Path, data_root: &Path) -> Result<(), EngineError> {
        let path = path.to_path_buf();
        let worker_path = path.clone();
        let worker_root = data_root.to_path_buf();
        let handle = thread::Builder::new()
            .name("hentaipaw-recycle".to_string())
            .spawn(move || recycle_on_sta_thread(&worker_path, &worker_root))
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

    fn recycle_on_sta_thread(path: &Path, data_root: &Path) -> Result<(), EngineError> {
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
        let Some(safety_link) = check_safety_link_path(path, &metadata)? else {
            let outcome = run_delete_operation(path, None)?;
            return finish_recycle(path, None, None, &outcome);
        };
        let Some(identity) = file_identity(path) else {
            return Err(io_error(
                format!(
                    "Could not read the file identity of {} before recycling it.",
                    path.display()
                ),
                path,
            ));
        };
        let journal = match TrashJournal::write_prepared(data_root, path, identity) {
            Ok(journal) => Arc::new(journal),
            Err(error) => {
                let journal_path = trash_journal_path(data_root);
                return Err(EngineError::new(
                    ErrorCode::StorageError,
                    format!(
                        "Could not write the Recycle Bin journal {} before moving {}: {error}",
                        journal_path.display(),
                        path.display()
                    ),
                )
                .with_path(journal_path.to_string_lossy()));
            }
        };
        if let Err(error) = ensure_safety_link(path, &safety_link) {
            let _ = journal.remove();
            return Err(error);
        }
        let outcome = match run_delete_operation(path, Some(&journal)) {
            Ok(outcome) => outcome,
            Err(error) => {
                let cleanup_succeeded = if fs::symlink_metadata(path).is_ok() {
                    remove_link(&safety_link).is_ok()
                } else {
                    restore_link(&safety_link, path).is_ok()
                };
                if cleanup_succeeded {
                    let _ = journal.remove();
                }
                return Err(error);
            }
        };
        finish_recycle(path, Some(&safety_link), Some(&journal), &outcome)
    }

    fn run_delete_operation(
        path: &Path,
        journal: Option<&Arc<TrashJournal>>,
    ) -> Result<OperationOutcome, EngineError> {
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
        let state = Arc::new(SinkState {
            journal: journal.cloned(),
            ..SinkState::default()
        });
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

    /// `PostDeleteItem`의 새 항목 여부로 성공을 확인하고 안전 링크와 기록을 정리한다.
    ///
    /// 새 항목이 없는데 원본이 사라졌으면 영구 삭제된 것이므로, 파일은 안전
    /// 하드 링크를 원래 이름으로 되돌리고 `trash_unavailable`을 돌려준다.
    /// 폴더는 되돌릴 링크가 없으므로 원본이 사라졌다면 절대 성공으로 보지 않는다.
    fn finish_recycle(
        path: &Path,
        safety_link: Option<&Path>,
        journal: Option<&Arc<TrashJournal>>,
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
            // 새 휴지통 항목을 본 순간 대개 이미 기록을 바꿨다. 쓰지 못했다면
            // 링크를 지우기 전에 다시 시도해, 링크만 남은 경우와 영구 삭제된
            // 경우를 다음 시작이 구별할 수 있게 한다.
            let mut marked_recycled = journal.is_none_or(|journal| journal.is_marked_recycled());
            if let Some(journal) = journal {
                if !marked_recycled && journal.mark_recycled().is_ok() {
                    marked_recycled = true;
                }
            }
            if let Some(link) = safety_link {
                if let Err(error) = remove_link(link) {
                    if !marked_recycled {
                        // 기록을 'recycled'로 남기지 못했으면, prepared 기록이
                        // 다음 시작에서 파일을 되살리지 않도록 기록만 지운다.
                        if let Some(journal) = journal {
                            let _ = journal.remove();
                        }
                    }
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
            if let Some(journal) = journal {
                if let Err(error) = journal.remove() {
                    eprintln!(
                        "HentaiPaw Downloader: could not remove the Recycle Bin journal after cleaning {}: {error}",
                        path.display()
                    );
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
            let mut link_removal_error = None;
            if let Some(link) = safety_link {
                if let Err(error) = remove_link(link) {
                    // prepared 기록을 남겨 다음 시작이 같은 파일의 링크를 다시 지우게 한다.
                    link_removal_error = Some(error);
                }
            }
            if link_removal_error.is_none() {
                if let Some(journal) = journal {
                    if let Err(error) = journal.remove() {
                        eprintln!(
                            "HentaiPaw Downloader: could not remove the Recycle Bin journal for {}: {error}",
                            path.display()
                        );
                    }
                }
            } else if let Some(error) = link_removal_error {
                return Err(io_error(
                    format!(
                        "Could not remove the safety hard link for {} after keeping the original: {error}",
                        path.display()
                    ),
                    path,
                ));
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
        if let Some(link) = safety_link {
            match fs::symlink_metadata(link) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if let Some(journal) = journal {
                        let _ = journal.remove();
                    }
                    return Err(trash_unavailable(
                        format!(
                            "Windows did not create a Recycle Bin item for {} and the original path is gone.",
                            path.display()
                        ),
                        path,
                    ));
                }
                Err(error) => {
                    // 기록과 링크를 남겨 다음 시작에서 다시 확인한다.
                    return Err(trash_unavailable(
                        format!(
                            "Could not inspect the safety hard link {} after {} disappeared: {error}",
                            link.display(),
                            path.display()
                        ),
                        path,
                    ));
                }
                Ok(_) => {
                    return match restore_link(link, path) {
                        Ok(()) => {
                            if let Some(journal) = journal {
                                let _ = journal.remove();
                            }
                            Err(trash_unavailable(
                                format!(
                                    "Windows permanently deleted {} instead of recycling it. The file was restored from its safety hard link.",
                                    path.display()
                                ),
                                path,
                            ))
                        }
                        Err(error) => Err(trash_unavailable(
                            format!(
                                "Windows permanently deleted {} instead of recycling it. The safety hard link remains at {}, but the original name could not be restored: {}",
                                path.display(),
                                link.display(),
                                error.message
                            ),
                            path,
                        )),
                    };
                }
            }
        }
        if let Some(journal) = journal {
            let _ = journal.remove();
        }
        Err(trash_unavailable(
            format!(
                "Windows did not create a Recycle Bin item for {} and the original path is gone.",
                path.display()
            ),
            path,
        ))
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
    }
}
