//! Windows 휴지통으로 결과물을 보내는 작은 경계.
//!
//! 제품 코드는 [`WindowsTrashBin`]을 쓴다. 시험은 [`TrashBin`]을 주입해
//! 휴지통을 쓸 수 없는 경우와 이동이 실패하는 경우를 흉내 낸다.

use std::path::Path;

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

#[cfg(windows)]
mod windows_trash {
    use std::fs;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
            _hrdelete: windows::core::HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows::core::Result<()> {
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

    fn recycle_on_sta_thread(path: &Path) -> Result<(), EngineError> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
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
        }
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

        if state.refused.load(Ordering::SeqCst) {
            return Err(trash_unavailable(
                format!(
                    "Windows would permanently delete {}, so the Recycle Bin move was cancelled.",
                    path.display()
                ),
                path,
            ));
        }
        if let Err(error) = performed {
            return Err(io_error(
                format!(
                    "Could not move {} to the Recycle Bin (HRESULT {error:?}).",
                    path.display()
                ),
                path,
            ));
        }
        if aborted {
            return Err(io_error(
                format!(
                    "The Recycle Bin move of {} was stopped before it completed.",
                    path.display()
                ),
                path,
            ));
        }
        if !state.saw_recycle_flag.load(Ordering::SeqCst)
            || state.delete_items.load(Ordering::SeqCst) == 0
        {
            return Err(trash_unavailable(
                format!(
                    "Windows did not confirm that {} would be moved to the Recycle Bin.",
                    path.display()
                ),
                path,
            ));
        }
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(_) => Err(io_error(
                format!(
                    "{} still exists after Windows reported a completed Recycle Bin move.",
                    path.display()
                ),
                path,
            )),
            Err(error) => Err(io_error(
                format!(
                    "Could not verify that {} left its original location: {error}",
                    path.display()
                ),
                path,
            )),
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
    }
}
