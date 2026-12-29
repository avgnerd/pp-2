//! 실제 Windows 휴지통으로 폴더와 `.cbz`를 보내는지 확인한다.
//!
//! `$Recycle.Bin`의 `$I` 메타데이터에서 **이 시험이 만든 원래 경로**와 일치하는
//! 항목만 찾아 검증하고, 같은 항목의 `$R` 내용과 `$I` 메타데이터만 지운다.
//! `SHEmptyRecycleBin` 같은 휴지통 전체 비우기 API는 쓰지 않는다.

#[cfg(windows)]
mod windows_probe {
    use std::fs;
    use std::io;
    use std::path::{Component, Path, PathBuf};

    #[derive(Debug, Clone)]
    pub struct RecycledEntry {
        pub metadata_path: PathBuf,
        pub content_path: PathBuf,
        pub original_path: PathBuf,
    }

    pub struct RecycleBinProbe {
        original: PathBuf,
    }

    impl RecycleBinProbe {
        pub fn new(original: &Path) -> Self {
            Self {
                original: original.to_path_buf(),
            }
        }

        pub fn entries(&self) -> Vec<RecycledEntry> {
            find_entries(&self.original)
        }

        pub fn cleanup(&self) {
            for entry in self.entries() {
                remove_entry(&entry).unwrap_or_else(|error| {
                    panic!(
                        "remove only the recycled test item {}: {error}",
                        entry.original_path.display()
                    )
                });
            }
        }
    }

    impl Drop for RecycleBinProbe {
        fn drop(&mut self) {
            // 단언이 실패해도 이 시험이 넣은 항목만 정리한다.
            for entry in self.entries() {
                let _ = remove_entry(&entry);
            }
        }
    }

    fn normalize_path(path: &str) -> String {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        path.replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }

    fn drive_root(path: &Path) -> Option<PathBuf> {
        let mut root = PathBuf::new();
        for component in path.components() {
            root.push(component.as_os_str());
            if matches!(component, Component::RootDir) {
                return Some(root);
            }
        }
        None
    }

    /// `$I` 파일에서 원래 경로를 읽는다.
    ///
    /// Windows 8 이상의 `$I`는 헤더 24바이트 뒤에 UTF-16 코드 단위 길이(4바이트)와
    /// NUL로 끝나는 경로를 둔다. Vista/7 형식은 헤더 24바이트 뒤에 바로 경로가
    /// 온다. 이 시험 환경은 Windows 10/11이라 보통 앞 형식이다.
    fn parse_original_path(bytes: &[u8]) -> Option<String> {
        if bytes.len() < 26 {
            return None;
        }
        let version = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
        let (start, bytes_len) = if version >= 2 {
            if bytes.len() < 28 {
                return None;
            }
            let units = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
            (28usize, units.saturating_mul(2))
        } else {
            (24usize, bytes.len().saturating_sub(24))
        };
        if start >= bytes.len() {
            return None;
        }
        let end = (start + bytes_len).min(bytes.len());
        let units = bytes[start..end]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect::<Vec<_>>();
        if units.is_empty() {
            return None;
        }
        String::from_utf16(&units).ok()
    }

    fn find_entries(original: &Path) -> Vec<RecycledEntry> {
        let Some(root) = drive_root(original) else {
            return Vec::new();
        };
        let recycle_bin = root.join("$Recycle.Bin");
        let wanted = normalize_path(&original.to_string_lossy());
        let mut entries = Vec::new();
        let Ok(sid_dirs) = fs::read_dir(&recycle_bin) else {
            return entries;
        };
        for sid_dir in sid_dirs.flatten() {
            let Ok(paths) = fs::read_dir(sid_dir.path()) else {
                continue;
            };
            for path in paths.flatten() {
                let metadata_path = path.path();
                let Some(name) = metadata_path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let Some(rest) = name.strip_prefix("$I") else {
                    continue;
                };
                let Ok(bytes) = fs::read(&metadata_path) else {
                    continue;
                };
                let Some(recorded) = parse_original_path(&bytes) else {
                    continue;
                };
                if normalize_path(&recorded) != wanted {
                    continue;
                }
                let content_path = metadata_path.with_file_name(format!("$R{rest}"));
                entries.push(RecycledEntry {
                    metadata_path,
                    content_path,
                    original_path: PathBuf::from(recorded),
                });
            }
        }
        entries
    }

    fn remove_entry(entry: &RecycledEntry) -> io::Result<()> {
        match fs::symlink_metadata(&entry.content_path) {
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&entry.content_path)?,
            Ok(_) => fs::remove_file(&entry.content_path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match fs::remove_file(&entry.metadata_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(windows)]
mod tests {
    use std::fs;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use hentaipaw_engine::{ErrorCode, JobStatus, OutputMode, TrashBin, WindowsTrashBin};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileStandardInfo, GetCompressedFileSizeW, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows::Win32::System::IO::DeviceIoControl;

    use super::windows_probe::RecycleBinProbe;
    use crate::redownload::{complete_article, settings_for, wait_for_cleanup_at};
    use crate::support::{list_dir_sorted, DurableHarness, VALID_WEBP};

    const EIGHT_TB: u64 = 8 * 1024 * 1024 * 1024 * 1024;
    const START_MARK: &[u8] = b"hentaipaw-8tb-sparse-start";
    const END_MARK: &[u8] = b"hentaipaw-8tb-sparse-end";

    /// 8TiB sparse 파일을 만든다. sparse 표시를 먼저 못 하면 크기를 늘리지 않고
    /// 바로 실패한다. 늘린 뒤에도 할당 크기가 작은지 확인하지 못하면 실패한다.
    fn create_8tb_sparse_file(path: &Path) {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap_or_else(|error| panic!("create {}: {error}", path.display()));
        let handle = HANDLE(file.as_raw_handle());
        // SAFETY: handle은 열린 파일 핸들이며 FSCTL_SET_SPARSE는 입력·출력 버퍼가 필요 없다.
        unsafe { DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None) }
            .expect("mark the file sparse before extending it");
        file.write_all(START_MARK).expect("write start marker");
        file.seek(SeekFrom::Start(EIGHT_TB - END_MARK.len() as u64))
            .expect("seek to the end of the sparse file");
        file.write_all(END_MARK).expect("write end marker");
        file.set_len(EIGHT_TB).expect("extend to exactly 8 TiB");
        file.sync_all().expect("flush the sparse file");
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: FILE_STANDARD_INFO는 FileStandardInfo에 맞는 출력 버퍼다.
        unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                &mut info as *mut FILE_STANDARD_INFO as *mut core::ffi::c_void,
                std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
            )
        }
        .expect("read sparse file standard info");
        assert_eq!(info.EndOfFile as u64, EIGHT_TB);
        assert_eq!(info.NumberOfLinks, 1);
        assert!(
            info.AllocationSize >= 0 && (info.AllocationSize as u64) < 1024 * 1024 * 1024,
            "the 8 TiB file must stay sparse: allocation {} bytes",
            info.AllocationSize
        );
    }

    fn assert_8tb_sparse_content(path: &Path) {
        let mut file = fs::File::open(path).expect("open the restored sparse file");
        assert_eq!(file.metadata().expect("file metadata").len(), EIGHT_TB);
        let mut start = vec![0u8; START_MARK.len()];
        file.read_exact(&mut start).expect("read start marker");
        assert_eq!(start, START_MARK);
        file.seek(SeekFrom::Start(EIGHT_TB - END_MARK.len() as u64))
            .expect("seek to the end marker");
        let mut end = vec![0u8; END_MARK.len()];
        file.read_exact(&mut end).expect("read end marker");
        assert_eq!(end, END_MARK);
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut high = 0u32;
        // SAFETY: wide는 NUL로 끝나는 UTF-16 경로다.
        let low = unsafe { GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), Some(&mut high)) };
        assert_ne!(low, u32::MAX, "GetCompressedFileSizeW must succeed");
        let allocated = (u64::from(high) << 32) | u64::from(low);
        assert!(
            allocated < 1024 * 1024 * 1024,
            "the restored file must still be sparse: allocation {allocated} bytes"
        );
    }

    #[tokio::test]
    async fn real_recycle_bin_holds_a_deleted_completed_folder_and_only_the_test_cleans_it() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let root = harness.default_download_root.clone();
        let completed = complete_article(&harness, 9_604_901u64, &[VALID_WEBP]).await;
        wait_for_cleanup_at(&root).await;
        let folder = completed.output_folder.clone().expect("completed folder");
        let before_history = harness
            .engine()
            .completed_history()
            .await
            .expect("read history");
        let probe = RecycleBinProbe::new(&folder);
        assert!(
            probe.entries().is_empty(),
            "the new test path must not already be in the Recycle Bin"
        );

        let snapshot = harness
            .engine()
            .delete_job_files(&completed.id)
            .await
            .expect("send the completed folder to the real Recycle Bin");
        let job = snapshot
            .jobs
            .iter()
            .find(|job| job.id == completed.id)
            .expect("completed job remains in the list");
        assert_eq!(job.status, JobStatus::Completed);
        assert_eq!(job.output_folder, None);
        assert_eq!(job.output_archive, None);
        assert!(!folder.exists(), "the folder left its original location");
        assert_eq!(
            harness
                .engine()
                .completed_history()
                .await
                .expect("read history after deletion"),
            before_history,
            "Completed History is unchanged"
        );

        let entries = probe.entries();
        assert_eq!(
            entries.len(),
            1,
            "the real Recycle Bin holds exactly the test-created folder: {entries:?}"
        );
        let entry = &entries[0];
        assert!(entry.metadata_path.is_file(), "$I metadata exists");
        assert!(
            entry.content_path.is_dir(),
            "the recycled folder content exists"
        );
        let recycled_names = list_dir_sorted(&entry.content_path);
        assert!(
            recycled_names.iter().any(|name| name == "001.webp"),
            "the recycled folder keeps its Slide: {recycled_names:?}"
        );
        assert_eq!(
            fs::read(entry.content_path.join("001.webp")).expect("read recycled Slide"),
            VALID_WEBP
        );

        probe.cleanup();
        assert!(
            probe.entries().is_empty(),
            "cleanup removes only the test item's $R content and $I metadata"
        );
        assert!(!entry.metadata_path.exists());
        assert!(!entry.content_path.exists());
        harness.close().await;
    }

    #[tokio::test]
    async fn real_recycle_bin_holds_a_deleted_completed_cbz_file_and_only_the_test_cleans_it() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
        let root = harness.default_download_root.clone();
        let completed = complete_article(&harness, 9_604_902u64, &[VALID_WEBP]).await;
        wait_for_cleanup_at(&root).await;
        let archive = completed.output_archive.clone().expect("completed archive");
        let archive_bytes = fs::read(&archive).expect("read the completed .cbz");
        let before_history = harness
            .engine()
            .completed_history()
            .await
            .expect("read history");
        let probe = RecycleBinProbe::new(&archive);
        assert!(probe.entries().is_empty());

        let snapshot = harness
            .engine()
            .delete_job_files(&completed.id)
            .await
            .expect("send the completed .cbz to the real Recycle Bin");
        let job = snapshot
            .jobs
            .iter()
            .find(|job| job.id == completed.id)
            .expect("completed job remains in the list");
        assert_eq!(job.status, JobStatus::Completed);
        assert_eq!(job.output_folder, None);
        assert_eq!(job.output_archive, None);
        assert!(!archive.exists(), "the .cbz left its original location");
        assert_eq!(
            list_dir_sorted(&root),
            Vec::<String>::new(),
            "the safety hard link is removed after a successful recycle"
        );
        assert_eq!(
            harness
                .engine()
                .completed_history()
                .await
                .expect("read history after deletion"),
            before_history
        );

        let entries = probe.entries();
        assert_eq!(
            entries.len(),
            1,
            "the real Recycle Bin holds exactly the test-created .cbz: {entries:?}"
        );
        let entry = &entries[0];
        assert!(entry.metadata_path.is_file(), "$I metadata exists");
        assert!(
            entry.content_path.is_file(),
            "the recycled .cbz content exists"
        );
        assert_eq!(
            fs::read(&entry.content_path).expect("read recycled .cbz bytes"),
            archive_bytes,
            "the recycled .cbz has the original bytes"
        );

        probe.cleanup();
        assert!(
            probe.entries().is_empty(),
            "cleanup removes only the test item's $R content and $I metadata"
        );
        assert!(!entry.metadata_path.exists());
        assert!(!entry.content_path.exists());
        harness.close().await;
    }

    #[tokio::test]
    async fn restart_cleans_a_leftover_safety_link_or_restores_the_original() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
        let root = harness.default_download_root.clone();
        let completed = complete_article(&harness, 9_604_903u64, &[VALID_WEBP]).await;
        wait_for_cleanup_at(&root).await;
        let archive = completed.output_archive.clone().expect("archive");
        let archive_bytes = fs::read(&archive).expect("read archive bytes");
        let link = archive.with_file_name(format!(
            "{}.hentaipaw-trash-link",
            archive.file_name().expect("archive name").to_string_lossy()
        ));

        fs::hard_link(&archive, &link).expect("leave a safety link next to the original");
        harness.close().await;
        harness.open().await;
        assert!(archive.is_file());
        assert!(
            !link.exists(),
            "startup removes a leftover safety link when the original still exists"
        );

        harness.close().await;
        fs::hard_link(&archive, &link).expect("leave a safety link again");
        fs::remove_file(&archive).expect("simulate the original disappearing");
        harness.open().await;
        assert!(
            archive.is_file(),
            "startup restores the original from a leftover safety link"
        );
        assert!(!link.exists(), "the restored link name is gone");
        assert_eq!(
            fs::read(&archive).expect("read restored archive"),
            archive_bytes
        );
        let snapshot = harness.engine().snapshot();
        let job = snapshot
            .jobs
            .iter()
            .find(|job| job.id == completed.id)
            .expect("completed job remains");
        assert_eq!(job.status, JobStatus::Completed);
        assert_eq!(job.output_archive.as_deref(), Some(archive.as_path()));
        harness.close().await;
    }

    #[tokio::test]
    async fn real_trash_keeps_an_8tb_sparse_file_and_returns_trash_unavailable() {
        let temp = tempfile::tempdir().expect("create temporary folder for the sparse file");
        let path = temp.path().join("oversized.cbz");
        create_8tb_sparse_file(&path);
        let probe = RecycleBinProbe::new(&path);
        assert!(probe.entries().is_empty());

        let error = WindowsTrashBin.recycle(&path).expect_err(
            "a sparse file larger than the Recycle Bin must not be reported as recycled",
        );
        assert_eq!(error.code, ErrorCode::TrashUnavailable, "{error:?}");
        assert_eq!(error.path.as_deref(), Some(path.to_string_lossy().as_ref()));

        assert!(path.is_file(), "the original file must remain at its name");
        assert_8tb_sparse_content(&path);
        assert_eq!(
            list_dir_sorted(temp.path()),
            vec!["oversized.cbz".to_string()],
            "the safety hard link must not remain next to the restored file"
        );
        assert!(
            probe.entries().is_empty(),
            "the oversized file must not have been added to the Recycle Bin"
        );
    }

    #[tokio::test]
    async fn real_trash_keeps_an_8tb_sparse_folder_and_returns_trash_unavailable() {
        let temp = tempfile::tempdir().expect("create temporary parent for the sparse folder");
        let folder = temp.path().join("oversized-folder");
        fs::create_dir(&folder).expect("create the oversized folder");
        let child = folder.join("huge.bin");
        create_8tb_sparse_file(&child);

        let error = WindowsTrashBin
            .recycle(&folder)
            .expect_err("a folder larger than the Recycle Bin must not be reported as recycled");
        assert_eq!(error.code, ErrorCode::TrashUnavailable, "{error:?}");
        assert_eq!(
            error.path.as_deref(),
            Some(folder.to_string_lossy().as_ref())
        );
        assert!(
            folder.is_dir(),
            "the oversized folder must remain at its name"
        );
        assert_8tb_sparse_content(&child);
        assert_eq!(
            list_dir_sorted(temp.path()),
            vec!["oversized-folder".to_string()],
            "nothing extra must be left in the parent of the folder"
        );
        assert_eq!(
            list_dir_sorted(&folder),
            vec!["huge.bin".to_string()],
            "nothing extra must be left inside the folder"
        );
    }
}
