//! 결과물을 여는 Windows 경계.
//!
//! 엔진은 [`hentaipaw_engine::OutputOpener`]를 통해 결과물 열기를 요청한다. 여기서는
//! Windows `ShellExecuteW`로 `"open"` 동작을 실행한다. 시험은 이 구현을 실제로
//! 호출하지 않는다.

use std::io;
use std::path::Path;

use hentaipaw_engine::OutputOpener;

/// Windows 기본 프로그램으로 결과물을 여는 [`OutputOpener`].
pub(crate) struct WindowsOutputOpener;

#[cfg(windows)]
impl OutputOpener for WindowsOutputOpener {
    fn open(&self, path: &Path) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
            text.encode_wide().chain(std::iter::once(0)).collect()
        }

        let operation = wide(std::ffi::OsStr::new("open"));
        let file = wide(path.as_os_str());
        // SAFETY: 두 UTF-16 문자열은 NUL로 끝나며 호출 동안 살아 있다. 부모 창 없이
        // 기본 연결 프로그램으로 열고, 반환값이 32를 넘으면 성공이다.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "ShellExecuteW could not open {} (code {code})",
                path.display()
            )))
        }
    }
}

#[cfg(not(windows))]
impl OutputOpener for WindowsOutputOpener {
    fn open(&self, _path: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "opening outputs is only supported on Windows",
        ))
    }
}
