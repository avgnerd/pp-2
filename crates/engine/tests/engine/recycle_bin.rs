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

    use hentaipaw_engine::{JobStatus, OutputMode};

    use super::windows_probe::RecycleBinProbe;
    use crate::redownload::{complete_article, settings_for, wait_for_cleanup_at};
    use crate::support::{list_dir_sorted, DurableHarness, VALID_WEBP};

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
}
