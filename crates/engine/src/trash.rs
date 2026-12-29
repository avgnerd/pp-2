//! Windows 휴지통으로 결과물을 보내는 경계. 시험은 [`TrashBin`]을 주입한다.
use crate::error::EngineError;
use std::path::{Path, PathBuf};
pub trait TrashBin: Send + Sync {
    /// 경로 하나를 보낸다. 불가·거부는 [`ErrorCode::TrashUnavailable`], 그 밖의
    /// 실패는 [`ErrorCode::IoError`]다. 이미 없는 경로는 성공이다.
    fn recycle(&self, path: &Path) -> Result<(), EngineError>;
}
/// `IFileOperation` 기본 구현. 파일은 앱 데이터 폴더의 기록에 경로를 남긴 뒤 보낸다.
#[derive(Debug, Clone)]
pub struct WindowsTrashBin(PathBuf);
impl WindowsTrashBin {
    /// `data_root`는 휴지통 기록 파일을 두는 앱 데이터 폴더다.
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self(data_root.into())
    }
}
impl TrashBin for WindowsTrashBin {
    fn recycle(&self, path: &Path) -> Result<(), EngineError> {
        #[cfg(windows)]
        {
            windows_trash::recycle(path, &self.0)
        }
        #[cfg(not(windows))]
        {
            use crate::error::ErrorCode;
            let _ = path;
            let _ = &self.0;
            Err(EngineError::new(
                ErrorCode::TrashUnavailable,
                "Moving files to the Recycle Bin is only available on Windows.",
            ))
        }
    }
}
#[cfg(windows)]
mod windows_trash {
    use crate::error::{EngineError, ErrorCode};
    use crate::trash_journal::{
        ensure_safety_link, io_error, journal_write_error, plan_safety_link, remove_link,
        restore_link, trash_unavailable, TrashJournal,
    };
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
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
    fn predelete_allows_recycle(dwflags: u32) -> bool {
        dwflags & (TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32) != 0
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        Recycled,
        Refused,
        Failed,
    }
    #[derive(Default)]
    struct SinkState {
        refused: AtomicBool,
        recycled: AtomicBool,
        journal: Option<Arc<TrashJournal>>,
    }
    /// `PreDeleteItem`에서 휴지통 표시가 없으면 `E_ABORT`로 영구 삭제를 막는다.
    ///
    /// 문서상 오류를 돌려주면 그 삭제와 남은 작업이 취소된다.
    #[implement(IFileOperationProgressSink)]
    struct DeleteSink {
        state: Arc<SinkState>,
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
            if predelete_allows_recycle(dwflags) {
                Ok(())
            } else {
                self.state.refused.store(true, Ordering::SeqCst);
                Err(E_ABORT.into())
            }
        }
        fn PostDeleteItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _hrdelete: windows::core::HRESULT,
            psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
            if !psinewlycreated.is_null() {
                self.state.recycled.store(true, Ordering::SeqCst);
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
    /// STA COM은 매 호출을 새 스레드에서 초기화·해제한다.
    pub(super) fn recycle(path: &Path, data_root: &Path) -> Result<(), EngineError> {
        let (worker_path, worker_root) = (path.to_path_buf(), data_root.to_path_buf());
        let handle = thread::Builder::new()
            .name("hentaipaw-recycle".into())
            .spawn(move || recycle_on_sta_thread(&worker_path, &worker_root))
            .map_err(|error| io_error(format!("could not start worker: {error}"), path))?;
        match handle.join() {
            Ok(result) => result,
            Err(_) => Err(EngineError::new(
                ErrorCode::InternalError,
                "The Recycle Bin worker thread panicked.",
            )),
        }
    }
    fn recycle_on_sta_thread(path: &Path, data_root: &Path) -> Result<(), EngineError> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(io_error("could not inspect path before recycling", path)),
        };
        let Some(plan) = plan_safety_link(path, &metadata)? else {
            let outcome = run_delete_operation(path, None)?;
            return finish_recycle(path, None, None, outcome);
        };
        let journal = TrashJournal::write_prepared(data_root, path, plan.identity)
            .map(Arc::new)
            .map_err(|error| journal_write_error(data_root, &error))?;
        if let Err(error) = ensure_safety_link(path, &plan) {
            let _ = journal.remove();
            return Err(error);
        }
        let link = plan.path;
        let outcome = match run_delete_operation(path, Some(&journal)) {
            Ok(outcome) => outcome,
            Err(error) => {
                let cleaned = if fs::symlink_metadata(path).is_ok() {
                    remove_link(&link).is_ok()
                } else {
                    restore_link(&link, path).is_ok()
                };
                if cleaned {
                    let _ = journal.remove();
                }
                return Err(error);
            }
        };
        finish_recycle(path, Some(&link), Some(&journal), outcome)
    }
    fn run_delete_operation(
        path: &Path,
        journal: Option<&Arc<TrashJournal>>,
    ) -> Result<Outcome, EngineError> {
        let fail = |message: &str| io_error(message, path);
        // SAFETY: 이 스레드는 방금 만들었고 아직 COM을 초기화하지 않았다.
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if initialized.0 < 0 {
            return Err(fail(&format!("could not initialize COM: {initialized:?}")));
        }
        let _com = ComGuard;
        // SAFETY: COM은 위에서 STA로 초기화했다.
        let operation: IFileOperation =
            unsafe { CoCreateInstance(&FileOperation, None::<&IUnknown>, CLSCTX_ALL) }
                .map_err(|error| fail(&format!("could not create FileOperation: {error}")))?;
        // FOF_WANTNUKEWARNING은 대화상자를 띄우고 FOF_NOCONFIRMATION을 덮어쓴다.
        let flags = FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_NOERRORUI
            | FOF_SILENT
            | FOFX_RECYCLEONDELETE
            | FOFX_EARLYFAILURE;
        // SAFETY: flags는 SetOperationFlags가 받는 조합이며 operation은 유효하다.
        unsafe { operation.SetOperationFlags(flags) }
            .map_err(|error| fail(&format!("could not set operation flags: {error}")))?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: wide는 NUL로 끝나는 UTF-16 경로이며 호출 동안 살아 있다.
        let item: IShellItem =
            unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None::<&IBindCtx>) }
                .map_err(|error| fail(&format!("could not address Shell item: {error}")))?;
        let state = Arc::new(SinkState {
            journal: journal.cloned(),
            ..SinkState::default()
        });
        let sink: IFileOperationProgressSink = DeleteSink {
            state: Arc::clone(&state),
        }
        .into();
        // SAFETY: item과 sink는 호출 동안 살아 있고, sink는 이 작업에만 쓴다.
        unsafe { operation.DeleteItem(&item, &sink) }
            .map_err(|error| fail(&format!("could not declare deletion: {error}")))?;
        // SAFETY: STA에서 DeleteItem으로 선언한 작업을 실행한다.
        let _ = unsafe { operation.PerformOperations() };
        Ok(
            match (
                state.recycled.load(Ordering::SeqCst),
                state.refused.load(Ordering::SeqCst),
            ) {
                (true, _) => Outcome::Recycled,
                (false, true) => Outcome::Refused,
                _ => Outcome::Failed,
            },
        )
    }
    /// 결과에 따라 링크와 기록을 한곳에서 정리한다. 새 항목이 없는데 원본이
    /// 사라졌으면 파일은 안전 링크를 원래 이름으로 되돌리고, 폴더는 성공으로
    /// 보지 않는다. 링크 정리에 실패하면 기록을 남겨 다음 시작이 다시 한다.
    fn finish_recycle(
        path: &Path,
        link: Option<&Path>,
        journal: Option<&Arc<TrashJournal>>,
        outcome: Outcome,
    ) -> Result<(), EngineError> {
        let bad = |message: &str| trash_unavailable(message, path);
        let failed = |message: &str| io_error(message, path);
        let original_exists = match fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(failed(&format!("could not verify original path: {error}"))),
        };
        if outcome == Outcome::Recycled {
            if let Some(journal) = journal {
                let _ = journal.mark_recycled();
            }
        } else if !original_exists {
            let Some(link) = link else {
                return Err(bad(
                    "Windows did not create a Recycle Bin item and the original path is gone",
                ));
            };
            restore_link(link, path).map_err(|error| {
                bad(&format!(
                    "Windows permanently deleted it; the safety link remains but restore failed: {error}"
                ))
            })?;
            eprintln!(
                "HentaiPaw Downloader: restored {} from its safety link.",
                path.display()
            );
        }
        if let Some(link) = link {
            if let Err(error) = remove_link(link) {
                if outcome == Outcome::Recycled
                    && journal.is_some_and(|journal| !journal.is_marked_recycled())
                {
                    if let Some(journal) = journal {
                        let _ = journal.remove();
                    }
                }
                return Err(failed(&format!(
                    "could not remove safety link {}: {error}",
                    link.display()
                )));
            }
        }
        if let Some(journal) = journal {
            if let Err(error) = journal.remove() {
                eprintln!("HentaiPaw Downloader: could not remove trash journal: {error}");
            }
        }
        match outcome {
            Outcome::Recycled if original_exists => {
                Err(failed("file still exists after a completed recycle move"))
            }
            Outcome::Recycled => Ok(()),
            Outcome::Refused if original_exists => {
                Err(bad("Windows refused to recycle it; the original was kept"))
            }
            Outcome::Failed if original_exists => Err(failed(
                "could not move it to the Recycle Bin; the original was kept",
            )),
            _ => Err(bad(
                "Windows did not move it to the Recycle Bin; the original was restored",
            )),
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn predelete_flag_must_say_recycle() {
            assert!(predelete_allows_recycle(
                TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32
            ));
            assert!(!predelete_allows_recycle(0));
            assert!(!predelete_allows_recycle(
                TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 & !0x80
            ));
        }
    }
}
