//! 이슈 #11 구현 계약: **Output Mode**와 검증된 `.cbz` 결과물 시험.

use std::io::Read;
use std::path::{Path, PathBuf};

use hentaipaw_engine::{DownloadJob, ErrorCode, JobStatus, OutputMode, Settings};

use crate::support::{
    article_url, assert_archive_contents, assert_folder_contents, large_webp, list_dir_sorted,
    naming_archive_path, publish_slides, read_archive, request_count, save_slide_limit,
    slide_facts, staging_folder, stored_paths, submit_one_article, try_staging_folder,
    wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness, EngineHarness,
    TestArticle, TestResponse, LARGE_SLIDE_BYTES, VALID_JPEG, VALID_PNG, VALID_WEBP,
};

fn settings_for(root: &Path, template: &str, mode: OutputMode, sidecars: bool) -> Settings {
    Settings {
        download_root: root.to_path_buf(),
        metadata_sidecars: sidecars,
        output_template: template.to_string(),
        output_mode: mode,
        max_concurrent_jobs: 2,
        max_concurrent_slides_per_job: 4,
        max_concurrent_requests: 8,
        listing_batch_pages: 10,
        proxy: Default::default(),
    }
}

async fn use_settings(harness: &EngineHarness, template: &str, mode: OutputMode, sidecars: bool) {
    harness
        .engine
        .update_settings(settings_for(
            &harness.download_root(),
            template,
            mode,
            sidecars,
        ))
        .await
        .expect("save the test Settings");
}

async fn use_durable_settings(
    harness: &DurableHarness,
    template: &str,
    mode: OutputMode,
    sidecars: bool,
) {
    harness
        .engine()
        .update_settings(settings_for(
            &harness.default_download_root,
            template,
            mode,
            sidecars,
        ))
        .await
        .expect("save the durable test Settings");
}

/// 완료 기록은 커밋됐지만 정리가 막힌 `cbz` 작업의 staging을 남긴다.
///
/// 돌려준 핸들을 쥐고 있는 동안에는 완료 뒤 정리와 빈 부모 삭제가 막힌다.
async fn leave_completed_cbz_staging(
    harness: &DurableHarness,
    article_id: u64,
) -> (String, PathBuf, std::fs::File) {
    use crate::support::open_handle_blocking_rename;

    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    (submitted.id, staging, handle)
}

fn output_folder(job: &DownloadJob) -> PathBuf {
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    job.output_folder
        .clone()
        .expect("the completed Download Job has an output folder")
}

fn output_archive(job: &DownloadJob) -> PathBuf {
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    job.output_archive
        .clone()
        .expect("the completed Download Job has an output archive")
}

fn archive_names(path: &Path) -> Vec<String> {
    read_archive(path)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// **Metadata Sidecar** 없이 **Slide**만 든 폴더인지 확인한다.
fn assert_slide_only_folder(folder: &Path, slides: &[&[u8]]) {
    let expected = (1..=slides.len())
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    assert_eq!(list_dir_sorted(folder), expected);
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(
            std::fs::read(folder.join(format!("{:03}.webp", offset + 1)))
                .expect("read folder Slide"),
            *bytes,
            "folder Slide {} bytes",
            offset + 1
        );
    }
}

/// **Metadata Sidecar** 없이 **Slide**만 든 `.cbz`인지 확인한다.
fn assert_slide_only_archive(archive: &Path, slides: &[&[u8]]) {
    let entries = read_archive(archive);
    let expected = (1..=slides.len())
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    assert_eq!(
        entries
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>(),
        expected
    );
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(
            entries[offset].1,
            *bytes,
            "archive Slide {} bytes",
            offset + 1
        );
    }
}

/// 세 모드가 정확히 그 결과물만 만들고 완료된 작업과 완료 기록이 실제로 만든
/// 경로만 담는지 확인한다.
#[tokio::test]
async fn all_three_output_modes_create_exactly_the_selected_deliverables() {
    let slides: [&[u8]; 3] = [VALID_WEBP, VALID_PNG, VALID_JPEG];
    for (index, mode) in [
        OutputMode::Folder,
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
    ]
    .into_iter()
    .enumerate()
    {
        let harness = EngineHarness::start().await;
        use_settings(&harness, "{id}", mode, true).await;
        let article_id = 9_910_001u64 + index as u64;
        publish_slides(&harness.site, article_id, &slides);
        let submitted =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(
            job.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            job.error
        );

        let root = harness.download_root();
        wait_for_condition("completed Download Job staging cleanup", || {
            !root.join(".hentaipaw-staging").exists()
        })
        .await;
        let folder = root.join(article_id.to_string());
        let archive = root.join(format!("{article_id}.cbz"));
        let mut expected_root = Vec::new();
        if matches!(mode, OutputMode::Folder | OutputMode::FolderAndCbz) {
            expected_root.push(article_id.to_string());
        }
        if matches!(mode, OutputMode::Cbz | OutputMode::FolderAndCbz) {
            expected_root.push(format!("{article_id}.cbz"));
        }
        expected_root.sort();
        assert_eq!(
            list_dir_sorted(&root),
            expected_root,
            "{mode:?}: the root must contain exactly the selected deliverables"
        );

        match mode {
            OutputMode::Folder => {
                assert_eq!(job.output_folder.as_deref(), Some(folder.as_path()));
                assert_eq!(job.output_archive, None);
            }
            OutputMode::Cbz => {
                assert_eq!(job.output_folder, None);
                assert_eq!(job.output_archive.as_deref(), Some(archive.as_path()));
            }
            OutputMode::FolderAndCbz => {
                assert_eq!(job.output_folder.as_deref(), Some(folder.as_path()));
                assert_eq!(job.output_archive.as_deref(), Some(archive.as_path()));
            }
        }

        let history = harness
            .engine
            .completed_history()
            .await
            .expect("read Completed History");
        assert_eq!(history.len(), 1, "{mode:?}");
        let record = &history[0];
        assert_eq!(record.article_id, article_id);
        assert_eq!(record.output_folder, job.output_folder, "{mode:?}");
        assert_eq!(record.output_archive, job.output_archive, "{mode:?}");
        assert_eq!(record.slide_count, 3);

        if mode != OutputMode::Cbz {
            assert_folder_contents(&folder, &slides);
        } else {
            assert!(!folder.exists(), "cbz mode must not create a folder");
        }

        if mode != OutputMode::Folder {
            assert!(archive.is_file(), "{mode:?}: archive must exist");
            assert_archive_contents(&archive, &slides);
            if mode == OutputMode::FolderAndCbz {
                for (name, bytes) in read_archive(&archive) {
                    assert_eq!(
                        std::fs::read(folder.join(&name)).expect("read folder counterpart"),
                        bytes,
                        "{name} must be byte-identical in the folder and the .cbz"
                    );
                }
            }
        } else {
            assert!(!archive.exists(), "folder mode must not create an archive");
        }
        harness.engine.shutdown().await;
    }
}

/// `.cbz`는 모든 항목을 `Stored`로 쓰고 **Slide Sequence** 순서 뒤에 켬·끔
/// 설정에 맞는 **Metadata Sidecar**만 넣는다. ZIP64 확장 필드도 확인한다.
#[tokio::test]
async fn cbz_entries_are_stored_zip64_in_slide_order_with_only_enabled_sidecars() {
    for sidecars in [true, false] {
        let harness = EngineHarness::start().await;
        use_settings(&harness, "{id}", OutputMode::Cbz, sidecars).await;
        let article_id = 9_910_101u64 + u64::from(sidecars);
        let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
        publish_slides(&harness.site, article_id, &slides);
        let submitted =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;
        let archive = output_archive(&job);

        let mut expected_names = vec!["001.webp".to_string(), "002.webp".to_string()];
        if sidecars {
            expected_names.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
        }
        let entries = read_archive(&archive);
        assert_eq!(
            entries
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>(),
            expected_names,
            "sidecars={sidecars}"
        );

        let facts = slide_facts(&harness.database_path(), &submitted.id);
        assert_eq!(facts.len(), 2);
        let file = std::fs::File::open(&archive).expect("open archive");
        let mut zip_archive = zip::ZipArchive::new(file).expect("parse archive");
        let raw = std::fs::read(&archive).expect("read archive bytes");
        for (offset, fact) in facts.iter().enumerate() {
            let entry = zip_archive.by_index(offset).expect("entry");
            assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
            assert_eq!(entry.size(), fact.byte_count.expect("verified size"));
            assert_eq!(entry.crc32(), fact.crc32.expect("verified CRC-32"));
            let header = entry.entry().header_start() as usize;
            assert_eq!(&raw[header..header + 4], b"PK\x03\x04");
            let method = u16::from_le_bytes([raw[header + 8], raw[header + 9]]);
            assert_eq!(method, 0, "local header must say Stored (0)");
            let name_len = u16::from_le_bytes([raw[header + 26], raw[header + 27]]) as usize;
            let extra_len = u16::from_le_bytes([raw[header + 28], raw[header + 29]]) as usize;
            let extra = &raw[header + 30 + name_len..header + 30 + name_len + extra_len];
            let mut cursor = 0usize;
            let mut has_zip64 = false;
            while cursor + 4 <= extra.len() {
                let id = u16::from_le_bytes([extra[cursor], extra[cursor + 1]]);
                let length = u16::from_le_bytes([extra[cursor + 2], extra[cursor + 3]]) as usize;
                if id == 0x0001 {
                    has_zip64 = true;
                }
                cursor += 4 + length;
            }
            assert!(
                has_zip64,
                "entry {} must carry a ZIP64 extra field for large archives",
                fact.filename
            );
            let local_size = u32::from_le_bytes([
                raw[header + 18],
                raw[header + 19],
                raw[header + 20],
                raw[header + 21],
            ]);
            let local_compressed = u32::from_le_bytes([
                raw[header + 22],
                raw[header + 23],
                raw[header + 24],
                raw[header + 25],
            ]);
            assert_eq!(local_size, u32::MAX, "ZIP64 size marker");
            assert_eq!(local_compressed, u32::MAX, "ZIP64 compressed-size marker");
        }
        if sidecars {
            let entries = read_archive(&archive);
            assert!(
                serde_json::from_slice::<serde_json::Value>(&entries[3].1).is_ok(),
                "info.json must be valid JSON"
            );
            assert!(
                std::str::from_utf8(&entries[2].1)
                    .expect("ComicInfo.xml is UTF-8")
                    .contains("<ComicInfo>"),
                "ComicInfo.xml must be a ComicInfo document"
            );
        }
        harness.engine.shutdown().await;
    }
}

/// 만들 때 쓴 `zip` 크레이트와 다른 읽기 경로로 `.NET ZipFile`이 `.cbz`를 열어
/// 모든 항목을 읽고, 압축하지 않은 크기와 내용이 같음을 확인한다.
#[cfg(windows)]
#[tokio::test]
async fn a_dotnet_zip_reader_opens_the_published_archive_independently() {
    let harness = EngineHarness::start().await;
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_910_201u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    publish_slides(&harness.site, article_id, &slides);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    let folder = output_folder(&job);
    let archive = output_archive(&job);

    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($env:HENTAIPAW_TEST_ARCHIVE)
try {
    foreach ($entry in $zip.Entries) {
        $stream = $entry.Open()
        $memory = New-Object System.IO.MemoryStream
        try { $stream.CopyTo($memory) } finally { $stream.Dispose() }
        $bytes = $memory.ToArray()
        $memory.Dispose()
        $encoded = [Convert]::ToBase64String($bytes)
        Write-Output ("{0}`t{1}`t{2}`t{3}" -f $entry.FullName, $bytes.Length, $entry.CompressedLength, $encoded)
    }
} finally {
    $zip.Dispose()
}
"#;
    let shell = if std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "exit 0"])
        .status()
        .is_ok_and(|status| status.success())
    {
        "powershell.exe"
    } else {
        "pwsh"
    };
    let output = std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HENTAIPAW_TEST_ARCHIVE", &archive)
        .output()
        .unwrap_or_else(|error| panic!("run {shell} .NET ZipFile reader: {error}"));
    assert!(
        output.status.success(),
        ".NET ZipFile reader failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let lines = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    let expected_names = ["001.webp", "002.webp", "ComicInfo.xml", "info.json"];
    assert_eq!(lines.len(), expected_names.len(), "{stdout}");
    for (line, name) in lines.iter().zip(expected_names) {
        let columns = line.split('\t').collect::<Vec<_>>();
        assert_eq!(columns.len(), 4, "unexpected .NET output line: {line}");
        assert_eq!(columns[0], name);
        let bytes = std::fs::read(folder.join(name)).expect("read folder counterpart");
        assert_eq!(
            columns[1].parse::<usize>().expect("length"),
            bytes.len(),
            ".NET must see the full uncompressed length for {name}"
        );
        assert_eq!(
            columns[2].parse::<usize>().expect("compressed length"),
            bytes.len(),
            ".NET must see CompressedLength == Length (Stored) for {name}"
        );
        let expected_base64 = base64_encode(&bytes);
        assert_eq!(columns[3], expected_base64, "bytes read by .NET for {name}");
    }
    harness.engine.shutdown().await;
}

#[cfg(windows)]
fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// 설정의 **Output Mode**는 저장되고 재시작 뒤에도 유지되며, 미리보기는
/// `cbz`에서만 `.cbz` 경로를 돌려준다.
#[tokio::test]
async fn output_mode_is_saved_across_restart_and_preview_matches_the_mode() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    assert_eq!(
        harness.engine().settings().output_mode,
        OutputMode::Folder,
        "a fresh engine defaults to folder only"
    );
    for mode in [
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
        OutputMode::Folder,
    ] {
        use_durable_settings(&harness, "{id}", mode, true).await;
        harness.reopen().await;
        assert_eq!(
            harness.engine().settings().output_mode,
            mode,
            "the saved Output Mode must survive restart"
        );
        let settings = harness.engine().settings();
        let preview = hentaipaw_engine::DownloaderEngine::preview_output_path(&settings)
            .expect("preview resolves");
        let folder_preview = hentaipaw_engine::DownloaderEngine::preview_output_path(&Settings {
            output_mode: OutputMode::Folder,
            ..settings.clone()
        })
        .expect("folder preview resolves");
        assert_eq!(
            preview,
            if mode == OutputMode::Cbz {
                let mut text = folder_preview.into_os_string();
                text.push(".cbz");
                PathBuf::from(text)
            } else {
                folder_preview
            },
            "{mode:?}: preview path"
        );
    }
    harness.close().await;
}

/// 이전 버전의 스키마 5 DB를 열면 설정과 기존 작업·완료 기록이 `folder`로
/// 이어지고, 기존 진행률과 데이터를 잃지 않는다.
#[tokio::test]
async fn opening_a_schema_five_database_defaults_settings_jobs_and_history_to_folder() {
    const SCHEMA_V5: &str = r#"
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'paused', 'completed', 'failed', 'cancelled')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL,
    staging_folder TEXT,
    final_folder TEXT,
    metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1)),
    output_template TEXT NOT NULL DEFAULT '{id}'
);
CREATE INDEX jobs_article_id ON jobs (article_id);
CREATE TABLE job_slides (
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    slide_index INTEGER NOT NULL CHECK (slide_index >= 1),
    url TEXT NOT NULL,
    filename TEXT NOT NULL,
    byte_count INTEGER CHECK (byte_count IS NULL OR byte_count >= 0),
    crc32 INTEGER CHECK (crc32 IS NULL OR (crc32 >= 0 AND crc32 <= 4294967295)),
    PRIMARY KEY (job_id, slide_index)
);
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    download_root TEXT NOT NULL,
    metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1)),
    output_template TEXT NOT NULL DEFAULT '[{artist}] {title} ({id})'
);
CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT NOT NULL,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
PRAGMA user_version = 5;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let old_folder = root.join("12345");
    let new_article_id = 9_930_002u64;
    std::fs::create_dir_all(&old_folder).expect("create old output folder");
    std::fs::write(old_folder.join("001.webp"), VALID_WEBP).expect("write old Slide");
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root");
        let connection =
            rusqlite::Connection::open(harness.database_path()).expect("create schema 5 database");
        connection
            .execute_batch(SCHEMA_V5)
            .expect("apply schema 5 SQL");
        connection
            .execute(
                "INSERT INTO settings (id, download_root, metadata_sidecars, output_template)
                 VALUES (1, ?1, 0, '{id}')",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 5 Settings");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, slide_count, completed_at)
                 VALUES (12345, 'Old Article', 'https://hentaipaw.com/articles/12345', ?1, 1,
                         '2026-01-02T03:04:05Z')",
                [old_folder.to_string_lossy().into_owned()],
            )
            .expect("insert old history");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, error_json,
                                    download_root, staging_folder, final_folder, metadata_sidecars,
                                    output_template)
                 VALUES ('job-1', 12345, 'https://hentaipaw.com/articles/12345', 'completed', 1, 1,
                         NULL, ?1, NULL, ?2, NULL, NULL, 0, '{id}')",
                [
                    old_folder.to_string_lossy().into_owned(),
                    root.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert old completed job");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, error_json,
                                    download_root, staging_folder, final_folder, metadata_sidecars,
                                    output_template)
                 VALUES ('job-2', ?1, ?2, 'queued', 0, NULL, NULL, NULL, NULL, ?3, NULL, NULL, 1, '{id}')",
                rusqlite::params![
                    new_article_id as i64,
                    format!("https://hentaipaw.com/articles/{new_article_id}"),
                    root.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert queued schema 5 job");
    }
    publish_slides(&harness.site, new_article_id, &[VALID_WEBP]);

    harness.open().await;
    assert_eq!(
        harness.engine().settings().output_mode,
        OutputMode::Folder,
        "old Settings default to folder only"
    );
    assert!(
        !harness.engine().settings().metadata_sidecars,
        "old Settings values must be preserved"
    );
    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    assert_eq!(snapshot.jobs[0].status, JobStatus::Completed);
    assert_eq!(
        snapshot.jobs[0].output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    assert_eq!(snapshot.jobs[0].output_archive, None);

    let completed = wait_for_terminal(harness.engine(), "job-2").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(root.join(new_article_id.to_string()).as_path()),
        "the old queued job must continue in folder mode"
    );
    assert_eq!(completed.output_archive, None);
    assert!(!root.join(format!("{new_article_id}.cbz")).exists());

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read migrated history");
    assert_eq!(history.len(), 2);
    let old = history
        .iter()
        .find(|record| record.article_id == 12345)
        .expect("old history survives migration");
    assert_eq!(old.title, "Old Article");
    assert_eq!(old.output_folder.as_deref(), Some(old_folder.as_path()));
    assert_eq!(old.output_archive, None);
    harness.close().await;
    let connection =
        rusqlite::Connection::open(harness.database_path()).expect("open migrated database");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version");
    assert_eq!(version, i64::from(hentaipaw_engine::CURRENT_SCHEMA_VERSION));
}

/// **Output Mode**와 **Metadata Sidecar** 설정은 작업을 추가할 때 캡처되고,
/// 재시작과 설정 변경 뒤에도 그 작업에는 캡처한 값이 쓰인다. 새로 추가한
/// 작업만 바뀐 설정을 따른다.
#[tokio::test]
async fn captured_mode_and_sidecars_survive_restart_and_settings_changes() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    // Slide 1만 검증된 채로 닫는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(harness.engine(), 1).await;

    let first_id = 9_920_001u64;
    let slides: [&[u8]; 3] = [VALID_WEBP, VALID_PNG, VALID_JPEG];
    let paths = publish_slides(&harness.site, first_id, &slides);
    let first_gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, first_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    wait_for_condition("first Slide 2 request arrives before close", || {
        request_count(&harness.site, &paths[1]) >= 1
    })
    .await;
    harness.close().await;
    first_gate.release();

    let second_gate = harness.site.hold_response(&paths[1]);
    harness.open().await;
    wait_for_condition("recovered first job requests Slide 2", || {
        request_count(&harness.site, &paths[1]) >= 2
    })
    .await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    // 작업이 활성인 동안 설정을 폴더 전용·Sidecar 끔으로 바꾼다.
    use_durable_settings(&harness, "{id}", OutputMode::Folder, false).await;
    save_slide_limit(harness.engine(), 1).await;
    second_gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder, None);
    let archive = root.join(format!("{first_id}.cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    wait_for_condition("captured cbz staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&root), vec![format!("{first_id}.cbz")]);
    assert_eq!(
        archive_names(&archive),
        vec![
            "001.webp".to_string(),
            "002.webp".to_string(),
            "003.webp".to_string(),
            "ComicInfo.xml".to_string(),
            "info.json".to_string()
        ],
        "the captured sidecar setting must stay on for the old job"
    );
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(
            read_archive(&archive)[offset].1,
            *bytes,
            "captured .cbz Slide {}",
            offset + 1
        );
    }

    // 새 작업은 바뀐 설정을 쓴다.
    let second_id = 9_920_002u64;
    publish_slides(&harness.site, second_id, &[VALID_WEBP, VALID_PNG]);
    let second = submit_one_article(harness.engine(), &article_url(&harness.site, second_id)).await;
    let second_done = wait_for_terminal(harness.engine(), &second.id).await;
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "{:?}",
        second_done.error
    );
    assert_eq!(second_done.output_archive, None);
    assert_eq!(
        second_done.output_folder.as_deref(),
        Some(root.join(second_id.to_string()).as_path())
    );
    wait_for_condition("second job staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![format!("{first_id}.cbz"), second_id.to_string()]
    );
    harness.close().await;
}

/// 실패한 작업을 재시도하거나 처음부터 다시 받아도 추가할 때 캡처한 모드가
/// 유지된다.
#[tokio::test]
async fn retry_and_start_over_keep_the_output_mode_captured_when_added() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();

    // cbz로 캡처한 작업: 실패 후 설정을 folder로 바꾸고 재시도한다.
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let cbz_id = 9_920_101u64;
    let cbz_paths = publish_slides(&harness.site, cbz_id, &[VALID_WEBP, VALID_PNG]);
    let cbz_second = cbz_paths[1].clone();
    harness.site.serve(&cbz_second, TestResponse::status(500));
    let cbz_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, cbz_id)).await;
    let cbz_failed = wait_for_terminal(&harness.engine, &cbz_submitted.id).await;
    assert_eq!(cbz_failed.status, JobStatus::Failed);
    assert_eq!(cbz_failed.output_archive, None);

    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    harness
        .site
        .serve(&cbz_second, TestResponse::bytes(VALID_PNG.to_vec()));
    harness
        .engine
        .retry_job(&cbz_submitted.id)
        .await
        .expect("retry the failed job");
    let cbz_done = wait_for_terminal(&harness.engine, &cbz_submitted.id).await;
    assert_eq!(
        cbz_done.status,
        JobStatus::Completed,
        "{:?}",
        cbz_done.error
    );
    assert_eq!(cbz_done.output_folder, None);
    assert_eq!(
        cbz_done.output_archive.as_deref(),
        Some(root.join(format!("{cbz_id}.cbz")).as_path())
    );
    assert!(!root.join(cbz_id.to_string()).exists());
    assert!(root.join(format!("{cbz_id}.cbz")).is_file());

    // folderAndCbz로 캡처한 작업: 실패 후 설정을 folder로 바꾸고 처음부터 받는다.
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let both_id = 9_920_102u64;
    let both_paths = publish_slides(&harness.site, both_id, &[VALID_WEBP, VALID_JPEG]);
    let both_second = both_paths[1].clone();
    harness.site.serve(&both_second, TestResponse::status(500));
    let both_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, both_id)).await;
    let both_failed = wait_for_terminal(&harness.engine, &both_submitted.id).await;
    assert_eq!(both_failed.status, JobStatus::Failed);

    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    harness
        .site
        .serve(&both_second, TestResponse::bytes(VALID_JPEG.to_vec()));
    harness
        .engine
        .start_over_job(&both_submitted.id)
        .await
        .expect("start over the failed job");
    let both_done = wait_for_terminal(&harness.engine, &both_submitted.id).await;
    assert_eq!(
        both_done.status,
        JobStatus::Completed,
        "{:?}",
        both_done.error
    );
    let both_folder = root.join(both_id.to_string());
    let both_archive = root.join(format!("{both_id}.cbz"));
    assert_eq!(
        both_done.output_folder.as_deref(),
        Some(both_folder.as_path())
    );
    assert_eq!(
        both_done.output_archive.as_deref(),
        Some(both_archive.as_path())
    );
    assert_eq!(
        read_archive(&both_archive)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert!(both_folder.join("001.webp").is_file());

    // folder로 캡처한 작업: 실패 후 설정을 cbz로 바꾸고 재시도해도 폴더만.
    use_settings(&harness, "{id}", OutputMode::Folder, false).await;
    let folder_id = 9_920_103u64;
    let folder_paths = publish_slides(&harness.site, folder_id, &[VALID_WEBP, VALID_JPEG]);
    let folder_second = folder_paths[1].clone();
    harness
        .site
        .serve(&folder_second, TestResponse::status(500));
    let folder_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, folder_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &folder_submitted.id)
            .await
            .status,
        JobStatus::Failed
    );
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    harness
        .site
        .serve(&folder_second, TestResponse::bytes(VALID_JPEG.to_vec()));
    harness
        .engine
        .retry_job(&folder_submitted.id)
        .await
        .expect("retry the folder job");
    let folder_done = wait_for_terminal(&harness.engine, &folder_submitted.id).await;
    assert_eq!(
        folder_done.status,
        JobStatus::Completed,
        "{:?}",
        folder_done.error
    );
    assert_eq!(
        folder_done.output_folder.as_deref(),
        Some(root.join(folder_id.to_string()).as_path())
    );
    assert_eq!(folder_done.output_archive, None);
    assert!(!root.join(format!("{folder_id}.cbz")).exists());
    assert!(!root
        .join(folder_id.to_string())
        .join("ComicInfo.xml")
        .exists());

    harness.engine.shutdown().await;
}

/// 이미 있는 폴더·`.cbz`는 어느 모드에서도 건드리지 않는다. 그 작업의 모드가
/// 만드는 결과물 경로만 겹침으로 보고 접미사 규칙으로 다음 이름을 고르며,
/// 둘 다 만들 때는 두 결과물이 같은 새 이름을 쓴다.
#[tokio::test]
async fn existing_folders_and_archives_are_never_overwritten_and_collisions_advance_the_name() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    let mut expected_root: Vec<String> = Vec::new();

    // 1) folder 모드: 기존 폴더와 충돌한다.
    let folder_id = 9_940_001u64;
    let existing_folder = root.join(folder_id.to_string());
    std::fs::create_dir_all(&existing_folder).expect("create existing folder");
    std::fs::write(existing_folder.join("keep.txt"), b"old folder").expect("write sentinel");
    expected_root.push(folder_id.to_string());
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    publish_slides(&harness.site, folder_id, &[VALID_WEBP, VALID_PNG]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(&harness.engine, &article_url(&harness.site, folder_id))
            .await
            .id,
    )
    .await;
    let folder_output = output_folder(&job);
    assert_eq!(folder_output, root.join(format!("{folder_id} (2)")));
    assert_eq!(job.output_archive, None);
    expected_root.push(format!("{folder_id} (2)"));
    assert_eq!(
        std::fs::read(existing_folder.join("keep.txt")).expect("read old folder sentinel"),
        b"old folder"
    );
    assert!(folder_output.join("001.webp").is_file());

    // 2) cbz 모드: 기존 `.cbz`와 충돌한다.
    let archive_id = 9_940_002u64;
    let existing_archive = root.join(format!("{archive_id}.cbz"));
    std::fs::write(&existing_archive, b"existing archive bytes").expect("write sentinel");
    expected_root.push(format!("{archive_id}.cbz"));
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    publish_slides(&harness.site, archive_id, &[VALID_WEBP, VALID_PNG]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(&harness.engine, &article_url(&harness.site, archive_id))
            .await
            .id,
    )
    .await;
    assert_eq!(
        job.output_archive.as_deref(),
        Some(root.join(format!("{archive_id} (2).cbz")).as_path())
    );
    assert_eq!(job.output_folder, None);
    expected_root.push(format!("{archive_id} (2).cbz"));
    assert_eq!(
        std::fs::read(&existing_archive).expect("read old archive sentinel"),
        b"existing archive bytes"
    );
    assert!(!root.join(archive_id.to_string()).exists());
    let chosen_archive = root.join(format!("{archive_id} (2).cbz"));
    assert_archive_contents(&chosen_archive, &[VALID_WEBP, VALID_PNG]);

    // 3) cbz 모드: 기존 폴더가 같은 기본 이름을 쓰고 있어도 `.cbz`는 기본 이름을 쓴다.
    let folder_name_id = 9_940_003u64;
    let folder_name = root.join(folder_name_id.to_string());
    std::fs::create_dir_all(&folder_name).expect("create folder with the base name");
    std::fs::write(folder_name.join("keep.txt"), b"folder keeps its name").expect("write sentinel");
    expected_root.push(folder_name_id.to_string());
    publish_slides(&harness.site, folder_name_id, &[VALID_WEBP]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(&harness.engine, &article_url(&harness.site, folder_name_id))
            .await
            .id,
    )
    .await;
    let chosen_archive = root.join(format!("{folder_name_id}.cbz"));
    assert_eq!(
        job.output_archive.as_deref(),
        Some(chosen_archive.as_path()),
        "cbz mode only treats an existing .cbz as a collision"
    );
    expected_root.push(format!("{folder_name_id}.cbz"));
    assert_eq!(
        std::fs::read(folder_name.join("keep.txt")).expect("read folder sentinel"),
        b"folder keeps its name"
    );
    assert!(!root.join(format!("{folder_name_id} (2).cbz")).exists());

    // 4) folder 모드: 기존 `.cbz`가 같은 기본 이름을 쓰고 있어도 폴더는 기본 이름을 쓴다.
    let archive_name_id = 9_940_006u64;
    let existing_archive_name = root.join(format!("{archive_name_id}.cbz"));
    std::fs::write(&existing_archive_name, b"archive keeps its name")
        .expect("write archive sentinel");
    expected_root.push(format!("{archive_name_id}.cbz"));
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    publish_slides(&harness.site, archive_name_id, &[VALID_PNG]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(
            &harness.engine,
            &article_url(&harness.site, archive_name_id),
        )
        .await
        .id,
    )
    .await;
    let folder_output = output_folder(&job);
    assert_eq!(
        folder_output,
        root.join(archive_name_id.to_string()),
        "folder mode only treats an existing folder as a collision"
    );
    assert_eq!(job.output_archive, None);
    expected_root.push(archive_name_id.to_string());
    assert_eq!(
        std::fs::read(&existing_archive_name).expect("read archive sentinel"),
        b"archive keeps its name",
        "the existing .cbz must not be overwritten or deleted"
    );
    assert!(folder_output.join("001.webp").is_file());
    assert!(!root.join(format!("{archive_name_id} (2)")).exists());

    // 5) folderAndCbz 모드: 기존 폴더와 충돌하면 둘 다 `(2)` 이름을 쓴다.
    let both_folder_id = 9_940_004u64;
    let both_folder_collision = root.join(both_folder_id.to_string());
    std::fs::create_dir_all(&both_folder_collision).expect("create colliding folder");
    std::fs::write(both_folder_collision.join("keep.txt"), b"colliding folder")
        .expect("write sentinel");
    expected_root.push(both_folder_id.to_string());
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    publish_slides(&harness.site, both_folder_id, &[VALID_WEBP, VALID_JPEG]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(&harness.engine, &article_url(&harness.site, both_folder_id))
            .await
            .id,
    )
    .await;
    let expected_folder = root.join(format!("{both_folder_id} (2)"));
    let expected_archive = root.join(format!("{both_folder_id} (2).cbz"));
    assert_eq!(
        job.output_folder.as_deref(),
        Some(expected_folder.as_path())
    );
    assert_eq!(
        job.output_archive.as_deref(),
        Some(expected_archive.as_path())
    );
    assert!(!root.join(format!("{both_folder_id}.cbz")).exists());
    expected_root.push(format!("{both_folder_id} (2)"));
    expected_root.push(format!("{both_folder_id} (2).cbz"));
    assert_eq!(
        std::fs::read(both_folder_collision.join("keep.txt")).expect("read sentinel"),
        b"colliding folder"
    );
    assert!(expected_folder.join("001.webp").is_file());
    assert_archive_contents(&expected_archive, &[VALID_WEBP, VALID_JPEG]);

    // 6) folderAndCbz 모드: 기존 `.cbz`와 충돌하면 둘 다 `(2)` 이름을 쓴다.
    let both_archive_id = 9_940_005u64;
    let both_archive_collision = root.join(format!("{both_archive_id}.cbz"));
    std::fs::write(&both_archive_collision, b"colliding archive").expect("write sentinel");
    expected_root.push(format!("{both_archive_id}.cbz"));
    publish_slides(&harness.site, both_archive_id, &[VALID_PNG, VALID_JPEG]);
    let job = wait_for_terminal(
        &harness.engine,
        &submit_one_article(
            &harness.engine,
            &article_url(&harness.site, both_archive_id),
        )
        .await
        .id,
    )
    .await;
    let expected_folder = root.join(format!("{both_archive_id} (2)"));
    let expected_archive = root.join(format!("{both_archive_id} (2).cbz"));
    assert_eq!(
        job.output_folder.as_deref(),
        Some(expected_folder.as_path())
    );
    assert_eq!(
        job.output_archive.as_deref(),
        Some(expected_archive.as_path())
    );
    assert!(!root.join(both_archive_id.to_string()).exists());
    expected_root.push(format!("{both_archive_id} (2)"));
    expected_root.push(format!("{both_archive_id} (2).cbz"));
    assert_eq!(
        std::fs::read(&both_archive_collision).expect("read archive sentinel"),
        b"colliding archive"
    );
    assert_archive_contents(&expected_archive, &[VALID_PNG, VALID_JPEG]);

    wait_for_condition("collision test staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    expected_root.sort();
    assert_eq!(list_dir_sorted(&root), expected_root);
    harness.engine.shutdown().await;
}

/// 공개 도중 폴더 이름이 겹치면 먼저 놓은 `.cbz`를 옛 이름에 남기지 않고
/// staging으로 되돌린 뒤, 둘 다 다음 이름으로 공개한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_collision_during_publication_moves_both_outputs_to_the_next_name() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_940_101u64;
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();

    let first_base = root.join(article_id.to_string());
    wait_for_condition("archive is placed before the blocked folder move", || {
        naming_archive_path(&first_base).is_file()
    })
    .await;
    assert!(!first_base.exists(), "the folder move is still blocked");
    // 폴더 이름이 그 사이 다른 프로그램에 의해 생겼다고 가정한다.
    std::fs::create_dir(&first_base).expect("create a colliding folder during publication");
    std::fs::write(first_base.join("keep.txt"), b"new folder owner").expect("write sentinel");
    drop(handle);

    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let second_base = root.join(format!("{article_id} (2)"));
    let second_archive = root.join(format!("{article_id} (2).cbz"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(second_base.as_path())
    );
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(second_archive.as_path())
    );
    assert!(
        !naming_archive_path(&first_base).exists(),
        "the earlier .cbz must not be left under the old name"
    );
    assert_eq!(
        std::fs::read(first_base.join("keep.txt")).expect("read colliding folder sentinel"),
        b"new folder owner"
    );
    assert!(second_base.join("001.webp").is_file());
    assert_archive_contents(&second_archive, &[VALID_WEBP, VALID_PNG]);
    wait_for_condition("rollback test staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![
            article_id.to_string(),
            format!("{article_id} (2)"),
            format!("{article_id} (2).cbz")
        ]
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    harness.engine.shutdown().await;
}

/// `folderAndCbz` 공개 중 폴더를 옮기기 직전에 **Slide**가 손상되면 이미 놓은
/// `.cbz`를 staging으로 되돌리고, 그 **Slide**의 검증 기록만 지워 다시 받게
/// 한다. 재시도는 손상된 Slide만 다시 받고 두 결과물을 같은 이름으로 완성한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slide_corrupted_during_both_publication_rolls_back_and_redownloads_only_it() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_940_301u64;
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &submitted.id);
    let blocked_slide = staging.join("001.webp");
    let handle = open_handle_blocking_rename(&blocked_slide);
    gate.release();
    let base = root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    wait_for_condition("archive placed while folder move is blocked", || {
        archive.is_file()
    })
    .await;
    assert!(!base.exists());
    // 폴더 이동이 재시도되는 동안 staging Slide 1을 같은 이름의 다른 크기로
    // 바꾼다. 작업이 실패로 끝날 때까지 핸들을 쥐어 이동을 막으므로 다음 크기
    // 재확인이 반드시 불일치를 찾는다.
    handle.set_len(1).expect("truncate the staged Slide 1");

    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    drop(handle);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(error.slide_index, Some(1), "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(blocked_slide.to_string_lossy().as_ref())
    );
    assert!(
        !archive.exists(),
        "the archive placed earlier must be rolled back"
    );
    assert!(!base.exists());
    assert_eq!(
        std::fs::metadata(&blocked_slide)
            .expect("inspect truncated Slide")
            .len(),
        1
    );
    assert!(
        staging.join("archive.cbz.part").is_file(),
        "the verified archive must be back in staging, not left under the old name"
    );
    let facts = slide_facts(&database, &submitted.id);
    assert_eq!(
        facts[0].byte_count, None,
        "the damaged Slide record is cleared"
    );
    assert_eq!(facts[0].crc32, None);
    assert_eq!(facts[1].byte_count, Some(VALID_PNG.len() as u64));
    assert!(facts[1].crc32.is_some());

    harness
        .engine
        .retry_job(&submitted.id)
        .await
        .expect("retry the failed job");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(base.as_path()),
        "the rolled-back archive must not force a new name"
    );
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    assert_eq!(
        request_count(&harness.site, &paths[0]),
        2,
        "only the damaged Slide must be downloaded again"
    );
    assert_eq!(
        request_count(&harness.site, &paths[1]),
        1,
        "the intact Slide must not be downloaded again"
    );
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        2
    );
    assert_folder_contents(&base, &[VALID_WEBP, VALID_PNG]);
    assert_archive_contents(&archive, &[VALID_WEBP, VALID_PNG]);
    wait_for_condition("slide mismatch rollback test staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![article_id.to_string(), format!("{article_id}.cbz")]
    );
    harness.engine.shutdown().await;
}

/// `cbz`만 만드는 작업에서 `.cbz`를 놓으려는 순간 같은 이름의 파일이 생기면
/// 덮어쓰거나 그 이름에 먼저 놓지 않고, 다음 이름으로 공개한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_archive_collision_while_publishing_cbz_chooses_the_next_name() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_940_401u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, &large]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("archive part is ready to be renamed", || {
        try_staging_folder(&database, &submitted.id)
            .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    // 이름 바꾸기가 공유 위반으로 재시도되는 동안 최종 경로 기록과 새 충돌
    // 파일이 생긴 상황을 만든다.
    let handle = open_handle_blocking_rename(&part);
    let base = root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    wait_for_condition(
        "final path is recorded while the archive rename is blocked",
        || stored_paths(&database, &submitted.id).1.as_deref() == Some(base.as_path()),
    )
    .await;
    assert!(part.is_file());
    assert!(!archive.exists());
    std::fs::write(&archive, b"foreign archive created during publication")
        .expect("create a colliding archive while publication is retrying");
    drop(handle);

    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder, None);
    let chosen = root.join(format!("{article_id} (2).cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(chosen.as_path()));
    assert_eq!(
        std::fs::read(&archive).expect("read foreign archive"),
        b"foreign archive created during publication",
        "the colliding archive must never be overwritten or deleted"
    );
    assert!(chosen.is_file());
    assert_archive_contents(&chosen, &[VALID_WEBP, large.as_slice()]);
    assert!(!part.exists());
    wait_for_condition("archive collision staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![format!("{article_id} (2).cbz"), format!("{article_id}.cbz")]
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    harness.engine.shutdown().await;
}

/// 완료 기록이 실패하면 결과물을 놓았더라도 완료·히스토리를 기록하지 않고
/// 작업을 실패로 남긴다. cbz는 staging을 남기고, 재시도하면 이미 놓인 결과물을
/// 다시 만들거나 다시 받지 않고 완료 기록만 한다.
#[tokio::test]
async fn completion_record_failure_leaves_deliverables_and_retry_completes_without_network() {
    for mode in [OutputMode::Cbz, OutputMode::FolderAndCbz] {
        let harness = EngineHarness::start().await;
        let root = harness.download_root();
        use_settings(&harness, "{id}", mode, true).await;
        let article_id = 9_940_201u64 + u64::from(mode == OutputMode::FolderAndCbz);
        let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
        {
            let connection =
                rusqlite::Connection::open(harness.database_path()).expect("open database");
            connection
                .execute_batch(
                    "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
                     BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
                )
                .expect("install failing history trigger");
        }
        let submitted =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(failed.status, JobStatus::Failed, "{mode:?}");
        assert_eq!(
            failed.error.as_ref().map(|error| error.code),
            Some(ErrorCode::StorageError),
            "{mode:?}"
        );
        assert_eq!(failed.output_folder, None, "{mode:?}");
        assert_eq!(failed.output_archive, None, "{mode:?}");
        assert!(
            harness
                .engine
                .completed_history()
                .await
                .expect("read history")
                .is_empty(),
            "{mode:?}: no history may be committed"
        );
        let folder = root.join(article_id.to_string());
        let archive = naming_archive_path(&folder);
        assert!(archive.is_file(), "{mode:?}: the archive is placed");
        assert_eq!(
            folder.exists(),
            mode == OutputMode::FolderAndCbz,
            "{mode:?}: folder only exists in folderAndCbz"
        );
        let database = harness.database_path();
        assert_eq!(
            stored_paths(&database, &submitted.id).1.as_deref(),
            Some(folder.as_path()),
            "{mode:?}: placed outputs keep the recorded final path for retry"
        );
        let staging = staging_folder(&database, &submitted.id);
        match mode {
            OutputMode::Cbz => {
                assert!(
                    staging.join("001.webp").is_file(),
                    "cbz keeps staging when its completion record fails"
                );
            }
            OutputMode::FolderAndCbz => {
                assert!(!staging.exists(), "the folder move consumed staging");
                assert!(folder.join("001.webp").is_file());
            }
            OutputMode::Folder => unreachable!(),
        }
        {
            let connection = rusqlite::Connection::open(database).expect("open database");
            connection
                .execute_batch("DROP TRIGGER refuse_history_insert;")
                .expect("drop failing history trigger");
        }
        let requests_before_retry = harness.site.request_paths().len();
        harness
            .engine
            .retry_job(&submitted.id)
            .await
            .expect("retry the failed job");
        let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            completed.error
        );
        assert_eq!(
            harness.site.request_paths().len(),
            requests_before_retry,
            "{mode:?}: retry must not re-download or rebuild"
        );
        assert_eq!(
            completed.output_folder.as_deref(),
            (mode == OutputMode::FolderAndCbz).then_some(folder.as_path())
        );
        assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
        wait_for_condition("retry completion staging cleanup", || {
            !root.join(".hentaipaw-staging").exists()
        })
        .await;
        assert!(
            !staging.exists(),
            "{mode:?}: staging must be deleted after the commit"
        );
        let history = harness
            .engine
            .completed_history()
            .await
            .expect("read history after retry");
        assert_eq!(history.len(), 1, "{mode:?}");
        assert_eq!(history[0].output_folder, completed.output_folder);
        assert_eq!(history[0].output_archive, completed.output_archive);
        assert_archive_contents(&archive, &[VALID_WEBP, VALID_PNG]);
        assert_eq!(request_count(&harness.site, &paths[0]), 1);
        assert_eq!(request_count(&harness.site, &paths[1]), 1);
        harness.engine.shutdown().await;
    }
}

/// `folderAndCbz`에서 폴더 옮기기가 실패해 `.cbz`를 staging으로 되돌린 작업은
/// 그 이름을 다른 작업이 맡아 완료한 뒤 재시도해도 다른 작업의 결과물을
/// 가져가지 않고, 자기 결과물은 다음 이름에 만든다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_folder_and_cbz_job_does_not_take_another_jobs_archive_after_retry() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::FolderAndCbz, false).await;
    let a_id = 9_970_001u64;
    let b_id = 9_970_002u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    let a_paths = publish_slides(&harness.site, a_id, &slides);
    let gate = harness.site.hold_response(&a_paths[1]);
    let a = submit_one_article(&harness.engine, &article_url(&harness.site, a_id)).await;
    wait_for_job(&harness.engine, &a.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &a.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();

    let failed = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert!(!root.join("shared").exists());
    assert!(!root.join("shared.cbz").exists());
    assert!(
        staging.join("archive.cbz.part").is_file(),
        "the archive must be back in staging after the rollback"
    );
    drop(handle);

    publish_slides(&harness.site, b_id, &slides);
    let b = submit_one_article(&harness.engine, &article_url(&harness.site, b_id)).await;
    let b_done = wait_for_terminal(&harness.engine, &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let shared_folder = root.join("shared");
    let shared_archive = root.join("shared.cbz");
    assert_eq!(
        b_done.output_folder.as_deref(),
        Some(shared_folder.as_path())
    );
    assert_eq!(
        b_done.output_archive.as_deref(),
        Some(shared_archive.as_path())
    );
    assert_slide_only_folder(&shared_folder, &slides);
    assert_slide_only_archive(&shared_archive, &slides);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&a.id)
        .await
        .expect("retry the failed job");
    let a_done = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "A must reuse its verified Slides without network requests"
    );
    let next_folder = root.join(format!("shared ({a_id})"));
    let next_archive = naming_archive_path(&next_folder);
    assert_eq!(a_done.output_folder.as_deref(), Some(next_folder.as_path()));
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(next_archive.as_path())
    );
    assert!(
        shared_archive.is_file(),
        "B's archive must remain at its own path"
    );
    assert_slide_only_folder(&shared_folder, &slides);
    assert_slide_only_archive(&shared_archive, &slides);
    assert_slide_only_folder(&next_folder, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let record_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
    };
    assert_eq!(record_for(b_id).output_folder, b_done.output_folder);
    assert_eq!(record_for(b_id).output_archive, b_done.output_archive);
    assert_eq!(record_for(a_id).output_folder, a_done.output_folder);
    assert_eq!(record_for(a_id).output_archive, a_done.output_archive);
    wait_for_condition("failed-job retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    harness.engine.shutdown().await;
}

/// `cbz`에서 `.cbz`를 놓기 전에 실패한 작업은 그 이름을 다른 작업이 맡아
/// 완료한 뒤 재시도해도 그 파일을 자기 결과물로 기록하지 않고 다음 이름에
/// 자기 `.cbz`를 만든다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_cbz_job_does_not_claim_another_jobs_archive_after_retry() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::Cbz, false).await;
    let a_id = 9_970_011u64;
    let b_id = 9_970_012u64;
    // 만드는 동안 `.cbz.part`를 잠글 수 있도록 큰 Slide를 쓴다.
    let large = large_webp(LARGE_SLIDE_BYTES);
    let slides: [&[u8]; 2] = [VALID_WEBP, &large];
    let paths_a = publish_slides(&harness.site, a_id, &slides);
    let a = submit_one_article(&harness.engine, &article_url(&harness.site, a_id)).await;
    let database = harness.database_path();
    wait_for_condition(
        "A's archive part is ready before its publish is blocked",
        || {
            try_staging_folder(&database, &a.id)
                .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
        },
    )
    .await;
    let staging = staging_folder(&database, &a.id);
    let part = staging.join("archive.cbz.part");
    let handle = open_handle_blocking_rename(&part);
    wait_for_condition("A records its final path while publish retries", || {
        stored_paths(&database, &a.id).1.as_deref() == Some(root.join("shared").as_path())
    })
    .await;
    let failed = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert!(!root.join("shared.cbz").exists());
    assert!(part.is_file(), "the unpublished part must stay in staging");
    drop(handle);

    publish_slides(&harness.site, b_id, &slides);
    let b = submit_one_article(&harness.engine, &article_url(&harness.site, b_id)).await;
    let b_done = wait_for_terminal(&harness.engine, &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let shared_archive = root.join("shared.cbz");
    assert_eq!(b_done.output_folder, None);
    assert_eq!(
        b_done.output_archive.as_deref(),
        Some(shared_archive.as_path())
    );
    assert_slide_only_archive(&shared_archive, &slides);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&a.id)
        .await
        .expect("retry the failed job");
    let a_done = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "A must reuse its verified Slides without network requests"
    );
    let next_archive = root.join(format!("shared ({a_id}).cbz"));
    assert_eq!(a_done.output_folder, None);
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(next_archive.as_path()),
        "A must not record B's archive as its own output"
    );
    assert!(
        shared_archive.is_file(),
        "B's archive must remain at its own path"
    );
    assert_slide_only_archive(&shared_archive, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let record_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
    };
    assert_eq!(record_for(b_id).output_archive, b_done.output_archive);
    assert_eq!(record_for(a_id).output_archive, a_done.output_archive);
    assert_eq!(request_count(&harness.site, &paths_a[0]), 1);
    harness.engine.shutdown().await;
}

/// 이름을 맡은 뒤 결과물을 놓기 전에 앱이 멈춘 `cbz` 작업이 이어받다가 기존
/// `.cbz`와 비교하기 전에 staging **Slide** 읽기 오류로 실패해도, 그 이름을
/// 다른 작업이 맡으면 실패한 기록을 비운다. 그 뒤 재시도는 다른 작업의
/// `.cbz`를 자기 것으로 기록하지 않고 다음 이름에 자기 결과물을 만든다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_that_stopped_after_claiming_a_name_does_not_take_the_next_jobs_archive() {
    use crate::support::{open_handle_blocking_rename, open_handle_denying_read};

    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "shared", OutputMode::Cbz, false).await;
    let a_id = 9_970_061u64;
    let b_id = 9_970_062u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    let slides: [&[u8]; 2] = [VALID_WEBP, &large];
    publish_slides(&harness.site, a_id, &slides);
    let a = submit_one_article(harness.engine(), &article_url(&harness.site, a_id)).await;
    let database = harness.database_path();

    wait_for_condition("A의 .cbz.part가 준비됨", || {
        try_staging_folder(&database, &a.id)
            .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
    })
    .await;
    let staging = staging_folder(&database, &a.id);
    let handle = open_handle_blocking_rename(&staging.join("archive.cbz.part"));
    wait_for_condition("A가 공유 이름을 맡음", || {
        stored_paths(&database, &a.id).1.as_deref() == Some(root.join("shared").as_path())
    })
    .await;

    // 이름을 맡은 뒤 결과물을 놓기 전에 엔진이 멈춘 상태를 만든다.
    harness.close().await;
    drop(handle);
    assert!(!root.join("shared.cbz").exists());
    assert!(staging.join("001.webp").is_file());

    // 이어받은 A가 기존 .cbz와 비교하기 전에 staging Slide를 읽지 못해 실패한다.
    let deny = open_handle_denying_read(&staging.join("001.webp"));
    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), &a.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert_eq!(
        failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::IoError)
    );
    drop(deny);

    // B가 같은 이름과 같은 내용으로 완료한다.
    publish_slides(&harness.site, b_id, &slides);
    let b = submit_one_article(harness.engine(), &article_url(&harness.site, b_id)).await;
    let b_done = wait_for_terminal(harness.engine(), &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let shared_archive = root.join("shared.cbz");
    assert_eq!(
        b_done.output_archive.as_deref(),
        Some(shared_archive.as_path())
    );
    assert_slide_only_archive(&shared_archive, &slides);

    // A를 재시도해도 B의 결과물을 가져가지 않고 다음 이름에 자기 .cbz를 만든다.
    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine()
        .retry_job(&a.id)
        .await
        .expect("retry the failed job");
    let a_done = wait_for_terminal(harness.engine(), &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "A must reuse its verified Slides without network requests"
    );
    let next_archive = root.join(format!("shared ({a_id}).cbz"));
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(next_archive.as_path()),
        "A must not record B's archive as its own output"
    );
    assert_eq!(a_done.output_folder, None);
    assert_slide_only_archive(&shared_archive, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let archive_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
            .output_archive
            .clone()
    };
    assert_eq!(archive_for(b_id), b_done.output_archive);
    assert_eq!(archive_for(a_id), a_done.output_archive);
    wait_for_condition("failed-job retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    harness.close().await;
}

/// `cbz` 작업이 `.cbz`를 놓은 뒤 완료 기록에 실패한 기록은 같은 기본 이름을
/// `folder` 작업이 맡아도 지우지 않는다. 두 작업이 함께 만드는 결과물 종류가
/// 없기 때문이다. 그러면 재시도는 이미 놓인 자기 `.cbz`를 다시 받거나 만들지
/// 않고 완료한다.
#[tokio::test]
async fn a_folder_job_claiming_the_base_name_keeps_a_failed_cbz_jobs_archive_record() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::Cbz, false).await;
    let cbz_id = 9_970_071u64;
    let folder_id = 9_970_072u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    publish_slides(&harness.site, cbz_id, &slides);
    {
        let connection =
            rusqlite::Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
                 BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
            )
            .expect("install failing history trigger");
    }
    let cbz_job = submit_one_article(&harness.engine, &article_url(&harness.site, cbz_id)).await;
    let cbz_failed = wait_for_terminal(&harness.engine, &cbz_job.id).await;
    assert_eq!(cbz_failed.status, JobStatus::Failed);
    assert_eq!(
        cbz_failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::StorageError)
    );
    let shared_archive = root.join("shared.cbz");
    assert_slide_only_archive(&shared_archive, &slides);
    {
        let connection =
            rusqlite::Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch("DROP TRIGGER refuse_history_insert;")
            .expect("drop failing history trigger");
    }

    use_settings(&harness, "shared", OutputMode::Folder, false).await;
    publish_slides(&harness.site, folder_id, &slides);
    let folder_job =
        submit_one_article(&harness.engine, &article_url(&harness.site, folder_id)).await;
    let folder_done = wait_for_terminal(&harness.engine, &folder_job.id).await;
    assert_eq!(
        folder_done.status,
        JobStatus::Completed,
        "{:?}",
        folder_done.error
    );
    let shared_folder = root.join("shared");
    assert_eq!(
        folder_done.output_folder.as_deref(),
        Some(shared_folder.as_path())
    );
    assert_eq!(folder_done.output_archive, None);
    assert_slide_only_folder(&shared_folder, &slides);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&cbz_job.id)
        .await
        .expect("retry the failed cbz job");
    let cbz_done = wait_for_terminal(&harness.engine, &cbz_job.id).await;
    assert_eq!(
        cbz_done.status,
        JobStatus::Completed,
        "{:?}",
        cbz_done.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "retry must reuse the placed archive and verified Slides"
    );
    assert_eq!(
        cbz_done.output_archive.as_deref(),
        Some(shared_archive.as_path()),
        "a folder claim must not clear the failed cbz job's recorded archive"
    );
    assert_eq!(cbz_done.output_folder, None);
    assert_slide_only_archive(&shared_archive, &slides);
    assert_slide_only_folder(&shared_folder, &slides);
    wait_for_condition("folder claim and cbz retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec!["shared".to_string(), "shared.cbz".to_string()]
    );
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let record_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
    };
    assert_eq!(
        record_for(folder_id).output_folder,
        folder_done.output_folder
    );
    assert_eq!(record_for(folder_id).output_archive, None);
    assert_eq!(record_for(cbz_id).output_folder, None);
    assert_eq!(record_for(cbz_id).output_archive, cbz_done.output_archive);
    harness.engine.shutdown().await;
}

/// `folderAndCbz` 작업이 `.cbz`를 놓은 채 폴더 이동과 되돌리기가 모두 막혀
/// 실패한 뒤 같은 이름을 `folder` 작업이 맡아도 그 실패한 기록은 남는다.
/// 폴더 작업은 폴더만 확인하므로 남아 있는 `.cbz`를 확인하지 못하기 때문이다.
/// 재시도는 남은 자기 `.cbz`를 staging으로 되돌려 두 결과물을 다음 이름에
/// 완성하고, 폴더 작업의 결과물과 그 이름은 그대로 둔다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_job_claiming_the_base_name_keeps_a_failed_folder_and_cbz_jobs_archive_record() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::FolderAndCbz, false).await;
    let a_id = 9_970_101u64;
    let b_id = 9_970_102u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    let a_paths = publish_slides(&harness.site, a_id, &slides);
    let gate = harness.site.hold_response(&a_paths[1]);
    let a = submit_one_article(&harness.engine, &article_url(&harness.site, a_id)).await;
    wait_for_job(&harness.engine, &a.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &a.id);
    let slide_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let shared_folder = root.join("shared");
    let shared_archive = root.join("shared.cbz");
    wait_for_condition("archive is placed before the blocked folder move", || {
        shared_archive.is_file()
    })
    .await;
    let archive_handle = open_handle_blocking_rename(&shared_archive);

    let failed = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    drop(slide_handle);
    drop(archive_handle);
    assert!(
        shared_archive.is_file(),
        "the archive that could not be rolled back stays at the recorded path"
    );
    assert!(!shared_folder.exists());
    assert_eq!(
        stored_paths(&database, &a.id).1.as_deref(),
        Some(shared_folder.as_path()),
        "a failed rollback leaves this job's archive at the recorded final path"
    );

    use_settings(&harness, "shared", OutputMode::Folder, false).await;
    publish_slides(&harness.site, b_id, &slides);
    let b = submit_one_article(&harness.engine, &article_url(&harness.site, b_id)).await;
    let b_done = wait_for_terminal(&harness.engine, &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    assert_eq!(
        b_done.output_folder.as_deref(),
        Some(shared_folder.as_path())
    );
    assert_eq!(b_done.output_archive, None);
    assert_slide_only_folder(&shared_folder, &slides);
    assert!(
        shared_archive.is_file(),
        "the folder claim must not delete or clear the failed job's archive"
    );

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&a.id)
        .await
        .expect("retry the failed job");
    let a_done = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "A must reuse its placed archive and verified Slides without network requests"
    );
    let next_folder = root.join(format!("shared ({a_id})"));
    let next_archive = naming_archive_path(&next_folder);
    assert_eq!(a_done.output_folder.as_deref(), Some(next_folder.as_path()));
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(next_archive.as_path())
    );
    assert!(
        !shared_archive.exists(),
        "A's old archive must be moved from the shared name, not left behind"
    );
    assert_slide_only_folder(&shared_folder, &slides);
    assert_slide_only_folder(&next_folder, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let record_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
    };
    assert_eq!(record_for(b_id).output_folder, b_done.output_folder);
    assert_eq!(record_for(b_id).output_archive, None);
    assert_eq!(record_for(a_id).output_folder, a_done.output_folder);
    assert_eq!(record_for(a_id).output_archive, a_done.output_archive);
    wait_for_condition("failed folder-and-cbz retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![
            "shared".to_string(),
            format!("shared ({a_id})"),
            format!("shared ({a_id}).cbz"),
        ]
    );
    harness.engine.shutdown().await;
}

/// 저장 폴더를 `root`에서 `root\.`으로 바꿔 같은 이름을 맡아도 두 표기는 한
/// 이름으로 비교해야 한다. 그렇지 않으면 실패한 작업의 기록이 남아 재시도가
/// 다른 작업이 그 이름에 놓은 `.cbz`를 자기 것으로 가져간다. 재시도는 자기
/// 결과물을 다음 이름에 완성하고 다른 작업의 결과물은 그대로 둔다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_retry_does_not_take_an_archive_claimed_through_a_dotted_download_root() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::FolderAndCbz, false).await;
    let a_id = 9_970_111u64;
    let b_id = 9_970_112u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    let a_paths = publish_slides(&harness.site, a_id, &slides);
    let gate = harness.site.hold_response(&a_paths[1]);
    let a = submit_one_article(&harness.engine, &article_url(&harness.site, a_id)).await;
    wait_for_job(&harness.engine, &a.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &a.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();

    let failed = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    drop(handle);
    let shared_folder = root.join("shared");
    let shared_archive = root.join("shared.cbz");
    assert!(!shared_folder.exists());
    assert!(!shared_archive.exists());
    assert!(
        staging.join("archive.cbz.part").is_file(),
        "the archive must be back in staging after the rollback"
    );

    let dotted_root = root.join(".");
    harness
        .engine
        .update_settings(settings_for(
            &dotted_root,
            "shared",
            OutputMode::FolderAndCbz,
            false,
        ))
        .await
        .expect("save Settings with a dotted download root");
    publish_slides(&harness.site, b_id, &slides);
    let b = submit_one_article(&harness.engine, &article_url(&harness.site, b_id)).await;
    let b_done = wait_for_terminal(&harness.engine, &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    assert_eq!(
        b_done.output_folder.as_deref(),
        Some(shared_folder.as_path())
    );
    assert_eq!(
        b_done.output_archive.as_deref(),
        Some(shared_archive.as_path())
    );
    assert_slide_only_folder(&shared_folder, &slides);
    assert_slide_only_archive(&shared_archive, &slides);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&a.id)
        .await
        .expect("retry the failed job");
    let a_done = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "A must reuse its verified Slides without network requests"
    );
    let next_folder = root.join(format!("shared ({a_id})"));
    let next_archive = naming_archive_path(&next_folder);
    assert_eq!(a_done.output_folder.as_deref(), Some(next_folder.as_path()));
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(next_archive.as_path())
    );
    assert!(
        shared_archive.is_file(),
        "B's archive must remain at its own path"
    );
    assert_slide_only_folder(&shared_folder, &slides);
    assert_slide_only_archive(&shared_archive, &slides);
    assert_slide_only_folder(&next_folder, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let record_for = |article_id: u64| {
        history
            .iter()
            .find(|record| record.article_id == article_id)
            .expect("Completed History record")
    };
    assert_eq!(record_for(b_id).output_folder, b_done.output_folder);
    assert_eq!(record_for(b_id).output_archive, b_done.output_archive);
    assert_eq!(record_for(a_id).output_folder, a_done.output_folder);
    assert_eq!(record_for(a_id).output_archive, a_done.output_archive);
    wait_for_condition("dotted-root retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![
            "shared".to_string(),
            format!("shared ({a_id})"),
            format!("shared ({a_id}).cbz"),
            "shared.cbz".to_string(),
        ]
    );
    harness.engine.shutdown().await;
}

/// 폴더 공개가 겹쳐 `.cbz`를 되돌리려 했는데 되돌리기마저 실패하면 최종 경로
/// 기록을 남긴다. 잠금을 푼 뒤 재시도하면 다시 받거나 만들지 않고 놓인 `.cbz`를
/// 회수해 두 결과물을 다음 이름에 완성한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_rollback_keeps_the_recorded_final_path_and_retry_completes_without_network() {
    use crate::support::open_handle_blocking_rename;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "shared", OutputMode::FolderAndCbz, false).await;
    let article_id = 9_970_021u64;
    let slides: [&[u8]; 2] = [VALID_WEBP, VALID_PNG];
    let paths = publish_slides(&harness.site, article_id, &slides);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &submitted.id);
    let slide_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let base = root.join("shared");
    let archive = naming_archive_path(&base);
    wait_for_condition("archive is placed before the blocked folder move", || {
        archive.is_file()
    })
    .await;
    let archive_handle = open_handle_blocking_rename(&archive);
    std::fs::create_dir(&base).expect("create a colliding folder during publication");
    std::fs::write(base.join("keep.txt"), b"new folder owner").expect("write sentinel");
    drop(slide_handle);

    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert_eq!(
        stored_paths(&database, &submitted.id).1.as_deref(),
        Some(base.as_path()),
        "a failed rollback leaves this job's archive at the recorded final path"
    );
    assert!(
        archive.is_file(),
        "the archive that could not be rolled back stays in place"
    );
    assert_eq!(
        std::fs::read(base.join("keep.txt")).expect("read colliding folder sentinel"),
        b"new folder owner"
    );
    drop(archive_handle);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&submitted.id)
        .await
        .expect("retry the failed job");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "retry must reuse the placed archive and verified Slides"
    );
    let next_base = root.join(format!("shared ({article_id})"));
    let next_archive = naming_archive_path(&next_base);
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(next_base.as_path())
    );
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(next_archive.as_path())
    );
    assert!(
        !archive.exists(),
        "the kept archive must be restored and moved to the next name"
    );
    assert_eq!(
        std::fs::read(base.join("keep.txt")).expect("read colliding folder sentinel"),
        b"new folder owner"
    );
    assert_slide_only_folder(&next_base, &slides);
    assert_slide_only_archive(&next_archive, &slides);
    harness.engine.shutdown().await;
}

/// `.cbz`를 만드는 중에도 일시정지는 곧바로 통하고, 만들던 파일을 지운 뒤
/// 받아 둔 **Slide**에서 이어서 다시 만든다. 이미지를 다시 받지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_while_a_cbz_is_building_stops_it_and_resume_reuses_verified_slides() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_950_001u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, &large]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("staging folder is recorded", || {
        try_staging_folder(&database, &submitted.id).is_some()
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    wait_for_condition("archive part starts building", || part.is_file()).await;
    let building = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job is in the snapshot");
    // .cbz를 만드는 동안에도 작업 상태는 Downloading이므로 속도는 타이밍에 따라
    // Some/None일 수 있다. 검증된 Slide 수와 전체 수만 단언한다.
    assert_eq!(
        building.progress.completed, 2,
        "the archive may only start after every Slide is verified"
    );
    assert_eq!(
        building.progress.total,
        Some(2),
        "the archive may only start after every Slide is verified"
    );
    assert!(
        !naming_archive_path(&root.join(article_id.to_string())).exists(),
        "no .cbz may appear in the output root while .cbz.part is being built"
    );

    let paused = harness
        .engine
        .pause_job(&submitted.id)
        .await
        .expect("pause the building job");
    let paused_job = paused
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("paused job");
    assert_eq!(
        paused_job.status,
        JobStatus::Paused,
        "pause must take effect while the archive is being built"
    );
    assert!(
        !part.exists(),
        "the partial archive must be removed when the build is interrupted"
    );
    assert!(!naming_archive_path(&root.join(article_id.to_string())).exists());
    assert!(staging.join("001.webp").is_file());
    assert!(staging.join("002.webp").is_file());
    let facts = slide_facts(&database, &submitted.id);
    assert!(
        facts
            .iter()
            .all(|fact| fact.byte_count.is_some() && fact.crc32.is_some()),
        "verified Slides and their records stay for resume"
    );
    let requests_before_resume = harness.site.request_paths().len();

    harness
        .engine
        .resume_job(&submitted.id)
        .await
        .expect("resume the paused job");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(harness.site.request_paths().len(), requests_before_resume);
    let archive = root.join(format!("{article_id}.cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    assert_archive_contents(&archive, &[VALID_WEBP, large.as_slice()]);
    wait_for_condition("paused-then-resumed staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&root), vec![format!("{article_id}.cbz")]);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    harness.engine.shutdown().await;
}

/// `.cbz`를 만드는 중 취소하면 만들던 파일을 포함한 이 작업의 임시 파일이
/// 남지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_while_a_cbz_is_building_removes_every_temporary_file() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    std::fs::create_dir_all(&root).expect("create download root");
    std::fs::write(root.join("keep.txt"), b"unrelated file").expect("write sentinel");
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_950_101u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    publish_slides(&harness.site, article_id, &[VALID_WEBP, &large]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("staging folder is recorded before cancel", || {
        try_staging_folder(&database, &submitted.id).is_some()
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    wait_for_condition("archive part starts building before cancel", || {
        part.is_file()
    })
    .await;

    let cancelled = harness
        .engine
        .cancel_job(&submitted.id)
        .await
        .expect("cancel the building job");
    let cancelled_job = cancelled
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("cancelled job");
    assert_eq!(cancelled_job.status, JobStatus::Cancelled);
    assert_eq!(cancelled_job.output_folder, None);
    assert_eq!(cancelled_job.output_archive, None);
    assert!(!part.exists());
    assert!(!staging.exists());
    assert!(!root.join(format!("{article_id}.cbz")).exists());
    assert_eq!(
        list_dir_sorted(&root),
        vec!["keep.txt"],
        "cancel must leave no staging, .cbz.part, or .cbz behind"
    );
    assert_eq!(
        std::fs::read(root.join("keep.txt")).expect("read sentinel"),
        b"unrelated file"
    );
    harness.engine.shutdown().await;
}

/// `.cbz`를 만드는 중 앱을 종료해도 만들기를 멈추고 부분 파일을 지우며, 다음
/// 시작에서 온전한 **Slide**를 다시 받지 않고 완료로 수렴한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_while_a_cbz_is_building_stops_and_the_next_start_completes_without_network() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_950_201u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    publish_slides(&harness.site, article_id, &[VALID_WEBP, &large]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("staging folder is recorded before shutdown", || {
        try_staging_folder(&database, &submitted.id).is_some()
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    wait_for_condition("archive part starts building before shutdown", || {
        part.is_file()
    })
    .await;
    let requests_at_shutdown = harness.site.request_paths().len();

    harness.close().await;

    assert!(
        !part.exists(),
        "shutdown must stop the build and remove the partial archive"
    );
    assert!(
        !root.join(format!("{article_id}.cbz")).exists(),
        "shutdown during the build must not publish a .cbz"
    );
    assert!(staging.join("001.webp").is_file());
    assert!(staging.join("002.webp").is_file());
    {
        let connection =
            rusqlite::Connection::open(&database).expect("open database after shutdown");
        let status: String = connection
            .query_row(
                "SELECT status FROM jobs WHERE id = ?1",
                [&submitted.id],
                |row| row.get(0),
            )
            .expect("read job status");
        assert_eq!(status, "downloading");
        let history: i64 = connection
            .query_row("SELECT COUNT(*) FROM completed_history", [], |row| {
                row.get(0)
            })
            .expect("count history");
        assert_eq!(history, 0);
    }

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_at_shutdown,
        "all Slides were verified before the build, so recovery needs no network"
    );
    let archive = root.join(format!("{article_id}.cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    assert_archive_contents(&archive, &[VALID_WEBP, large.as_slice()]);
    wait_for_condition("shutdown recovery staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&root), vec![format!("{article_id}.cbz")]);
    harness.close().await;
}

/// `.cbz` 만들기·검증은 앱 전체에서 한 번에 하나만 하고, 다른 작업의 다운로드는
/// 그동안에도 계속된다. 차례를 기다리는 작업도 곧바로 일시정지된다. 복구가
/// 기록된 최종 경로의 `.cbz`를 이 작업의 내용과 비교해 다르면 자기 것으로 보지
/// 않고, 같은 크기로 손상된 staging **Slide**만 다시 받는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cbz_builds_are_serialized_and_downloads_continue_while_one_job_builds() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let a_id = 9_950_301u64;
    let b_id = 9_950_302u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    let paths_a = publish_slides(&harness.site, a_id, &[&large]);
    let paths_b = publish_slides(&harness.site, b_id, &[VALID_WEBP, VALID_PNG]);
    let b_gate = harness.site.hold_response(&paths_b[1]);
    let a = submit_one_article(&harness.engine, &article_url(&harness.site, a_id)).await;
    let b = submit_one_article(&harness.engine, &article_url(&harness.site, b_id)).await;
    let database = harness.database_path();
    wait_for_condition(
        "A builds its archive part and B's staging is recorded",
        || {
            let a_staging = try_staging_folder(&database, &a.id);
            let b_staging = try_staging_folder(&database, &b.id);
            a_staging.is_some_and(|staging| staging.join("archive.cbz.part").is_file())
                && b_staging.is_some()
        },
    )
    .await;
    let a_staging = staging_folder(&database, &a.id);
    let a_part = a_staging.join("archive.cbz.part");
    let b_staging = staging_folder(&database, &b.id);
    wait_for_job(&harness.engine, &b.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    wait_for_condition("B's Slide 2 request reaches the gate", || {
        request_count(&harness.site, &paths_b[1]) >= 1
    })
    .await;
    assert!(
        a_part.is_file(),
        "A must still be building while B downloads its Slides"
    );

    b_gate.release();
    wait_for_condition(
        "B verifies every Slide while A's archive part is still being built",
        || {
            let facts = slide_facts(&database, &b.id);
            facts.len() == 2
                && facts
                    .iter()
                    .all(|fact| fact.byte_count.is_some() && fact.crc32.is_some())
                && a_part.is_file()
        },
    )
    .await;
    let b_part = b_staging.join("archive.cbz.part");
    let b_publish_path = root.join(format!("{b_id}.cbz"));
    let archive_part_count = || usize::from(a_part.is_file()) + usize::from(b_part.is_file());
    let observe_until = tokio::time::Instant::now() + std::time::Duration::from_millis(20);
    while tokio::time::Instant::now() < observe_until && a_part.is_file() {
        assert_eq!(
            archive_part_count(),
            1,
            "only A may have a .cbz.part while B is ready to build"
        );
        assert!(
            !b_publish_path.exists(),
            "B must not publish while A is still building"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert!(
        a_part.is_file(),
        "A must still be building after B reached the build stage"
    );
    assert_eq!(
        archive_part_count(),
        1,
        "B must wait for the one archive turn instead of building concurrently"
    );
    assert!(!b_publish_path.exists());

    let paused = harness
        .engine
        .pause_job(&b.id)
        .await
        .expect("pause waiting B");
    assert_eq!(
        paused
            .jobs
            .iter()
            .find(|job| job.id == b.id)
            .expect("B in snapshot")
            .status,
        JobStatus::Paused,
        "a job waiting for the archive turn must pause immediately"
    );
    assert!(!b_staging.join("archive.cbz.part").exists());
    assert!(b_staging.join("001.webp").is_file());
    assert!(b_staging.join("002.webp").is_file());

    let a_done = wait_for_terminal(&harness.engine, &a.id).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    let a_archive = root.join(format!("{a_id}.cbz"));
    assert_eq!(a_done.output_archive.as_deref(), Some(a_archive.as_path()));
    assert_archive_contents(&a_archive, &[large.as_slice()]);

    // 정지된 B의 기록된 최종 경로에 이 작업 것이 아닌 `.cbz`가 있는 상태를
    // 만든다. 그리고 staging의 Slide 하나를 같은 크기로 손상시킨다.
    let b_base = root.join(b_id.to_string());
    let foreign_archive = naming_archive_path(&b_base);
    std::fs::write(&foreign_archive, b"a foreign archive, not ours")
        .expect("write foreign archive at the recorded final path");
    {
        let connection = rusqlite::Connection::open(&database).expect("open observation database");
        connection
            .execute(
                "UPDATE jobs SET final_folder = ?1 WHERE id = ?2",
                rusqlite::params![b_base.to_string_lossy().into_owned(), b.id],
            )
            .expect("record a final path whose .cbz is foreign");
    }
    let b_slide1 = b_staging.join("001.webp");
    let mut corrupted = std::fs::read(&b_slide1).expect("read B Slide 1");
    assert_eq!(corrupted, VALID_WEBP);
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xff;
    std::fs::write(&b_slide1, &corrupted).expect("corrupt B Slide 1 with the same size");

    let article_b_requests = request_count(&harness.site, &article_url(&harness.site, b_id));
    let viewer_b_path = format!("/viewer?articleId={b_id}&page=1");
    let viewer_b_requests = request_count(&harness.site, &viewer_b_path);
    let slide1_requests = request_count(&harness.site, &paths_b[0]);
    let slide2_requests = request_count(&harness.site, &paths_b[1]);
    harness
        .engine
        .resume_job(&b.id)
        .await
        .expect("resume B after pausing while it waited for the archive turn");
    let b_done = wait_for_terminal(&harness.engine, &b.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let b_archive = root.join(format!("{b_id} (2).cbz"));
    assert_eq!(b_done.output_folder, None);
    assert_eq!(
        b_done.output_archive.as_deref(),
        Some(b_archive.as_path()),
        "a foreign .cbz at the recorded final path is not treated as this job's output"
    );
    assert_eq!(
        std::fs::read(&foreign_archive).expect("read foreign archive"),
        b"a foreign archive, not ours",
        "the foreign .cbz must never be overwritten or deleted"
    );
    assert_eq!(
        request_count(&harness.site, &article_url(&harness.site, b_id)),
        article_b_requests,
        "B's stored Slide Sequence is reused without refetching the Article"
    );
    assert_eq!(
        request_count(&harness.site, &viewer_b_path),
        viewer_b_requests + 1,
        "only a pending Slide causes the viewer to be reread for sequence comparison"
    );
    assert_eq!(
        request_count(&harness.site, &paths_b[0]),
        slide1_requests + 1,
        "the same-size corrupted Slide must be re-downloaded"
    );
    assert_eq!(
        request_count(&harness.site, &paths_b[1]),
        slide2_requests,
        "the intact Slide must not be re-downloaded"
    );
    assert_archive_contents(&b_archive, &[VALID_WEBP, VALID_PNG]);
    assert_eq!(request_count(&harness.site, &paths_a[0]), 1);

    wait_for_condition("serialized build test staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let mut expected_root = vec![
        format!("{a_id}.cbz"),
        format!("{b_id} (2).cbz"),
        format!("{b_id}.cbz"),
    ];
    expected_root.sort();
    assert_eq!(list_dir_sorted(&root), expected_root);
    harness.engine.shutdown().await;
}

/// 만든 `.cbz.part`를 다시 읽는 검증에서 내용이 기록과 다르면 공개하지 않고
/// `io_error`로 실패하며 staging의 **Slide**와 검증 기록은 남긴다. 재시도하면
/// 이미지를 다시 받지 않고 `.cbz`만 새로 만든다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_corrupted_archive_part_fails_verification_and_retry_rebuilds_without_redownload() {
    use std::io::{Seek, SeekFrom, Write};

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_950_401u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    let paths = publish_slides(&harness.site, article_id, &[&large]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("staging folder is recorded before corruption", || {
        try_staging_folder(&database, &submitted.id).is_some()
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    wait_for_condition(
        "archive part has written enough bytes before corruption",
        || {
            std::fs::metadata(&part)
                .map(|metadata| metadata.len() > 8 * 1024 * 1024)
                .unwrap_or(false)
        },
    )
    .await;
    {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part)
            .expect("open the building archive part to corrupt it");
        let mut byte = [0u8; 1];
        file.seek(SeekFrom::Start(200))
            .expect("seek into the first entry's stored data");
        file.read_exact(&mut byte).expect("read a data byte");
        byte[0] ^= 0xff;
        file.seek(SeekFrom::Start(200)).expect("seek back");
        file.write_all(&byte).expect("corrupt the data byte");
    }

    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(
        error.message.contains("failed verification"),
        "the error must explain the archive verification failure: {}",
        error.message
    );
    assert_eq!(failed.output_folder, None);
    assert_eq!(failed.output_archive, None);
    assert!(
        !naming_archive_path(&root.join(article_id.to_string())).exists(),
        "a mismatching archive must never be published"
    );
    assert!(
        staging.join("001.webp").is_file(),
        "staging Slides must stay after verification fails"
    );
    assert!(
        !part.exists(),
        "the rejected .cbz.part must not be left behind"
    );
    let facts = slide_facts(&database, &submitted.id);
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].byte_count, Some(large.len() as u64));
    assert_eq!(facts[0].crc32, Some(crc32fast::hash(&large)));
    assert!(stored_paths(&database, &submitted.id).1.is_none());

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&submitted.id)
        .await
        .expect("retry the failed verification");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "retry rebuilds the archive without re-downloading any Slide"
    );
    let archive = root.join(format!("{article_id}.cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    assert_archive_contents(&archive, &[large.as_slice()]);
    wait_for_condition("verification retry staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&root), vec![format!("{article_id}.cbz")]);
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    harness.engine.shutdown().await;
}

/// `.cbz`를 만드는 중 staging **Slide**를 읽을 수 없으면 검증 기록을 지우지
/// 않고 `path`·`slideIndex`를 담은 `io_error`로 실패한다. 잠금이 풀리면 다시
/// 받지 않고 아카이브만 다시 만들어 완료한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_staging_slide_read_error_during_archive_build_keeps_its_verification_record() {
    use crate::support::open_handle_denying_read;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_970_031u64;
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let database = harness.database_path();
    let staging = staging_folder(&database, &submitted.id);
    let blocked_slide = staging.join("001.webp");
    let handle = open_handle_denying_read(&blocked_slide);
    gate.release();

    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(error.slide_index, Some(1), "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(blocked_slide.to_string_lossy().as_ref())
    );
    let facts = slide_facts(&database, &submitted.id);
    assert_eq!(
        facts[0].byte_count,
        Some(VALID_WEBP.len() as u64),
        "a read error is not a mismatch; the verification record must stay"
    );
    assert_eq!(facts[0].crc32, Some(crc32fast::hash(VALID_WEBP)));
    assert_eq!(facts[1].byte_count, Some(VALID_PNG.len() as u64));
    assert!(facts[1].crc32.is_some());
    drop(handle);

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&submitted.id)
        .await
        .expect("retry the failed job");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "retry must rebuild the archive without downloading Slides again"
    );
    assert_eq!(
        request_count(&harness.site, &paths[0]),
        1,
        "the unreadable Slide must not be downloaded again"
    );
    let archive = root.join(format!("{article_id}.cbz"));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    assert_archive_contents(&archive, &[VALID_WEBP, VALID_PNG]);
    harness.engine.shutdown().await;
}

/// `.cbz.part`를 지우지 못하게 막힌 채 취소하면 staging이 남는다. 다음 시작의
/// 정리 대상에는 완료된 작업뿐 아니라 취소된 작업도 포함되어야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_jobs_blocked_archive_part_is_cleaned_at_next_start() {
    use crate::support::open_handle_blocking_rename;

    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_id = 9_970_041u64;
    let large = large_webp(LARGE_SLIDE_BYTES);
    publish_slides(&harness.site, article_id, &[VALID_WEBP, &large]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let database = harness.database_path();
    wait_for_condition("staging folder is recorded before cancel", || {
        try_staging_folder(&database, &submitted.id).is_some()
    })
    .await;
    let staging = staging_folder(&database, &submitted.id);
    let part = staging.join("archive.cbz.part");
    wait_for_condition("archive part starts building before cancel", || {
        part.is_file()
    })
    .await;
    let handle = open_handle_blocking_rename(&part);

    let cancelled = harness
        .engine()
        .cancel_job(&submitted.id)
        .await
        .expect("cancel the building job");
    let cancelled_job = cancelled
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("cancelled job");
    assert_eq!(cancelled_job.status, JobStatus::Cancelled);
    assert!(
        staging.exists(),
        "the blocked cleanup must leave staging behind for the next start"
    );
    assert!(
        part.is_file(),
        "the blocked part must survive the cancellation"
    );
    drop(handle);

    harness.close().await;
    harness.open().await;
    wait_for_condition("next start cleanup of cancelled job staging", || {
        !staging.exists() && !root.join(".hentaipaw-staging").exists()
    })
    .await;
    harness.close().await;
}

/// `folder`와 `folderAndCbz`는 staging 폴더를 최종 폴더로 옮기므로 완료 뒤
/// 빈 `.hentaipaw-staging` 부모만 남을 수 있다. 작업이 하나뿐이어도 다음 시작이
/// 그 빈 부모를 지운다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_single_completed_folder_job_removes_an_empty_staging_parent_on_next_start() {
    for mode in [OutputMode::Folder, OutputMode::FolderAndCbz] {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let root = harness.default_download_root.clone();
        use_durable_settings(&harness, "{id}", mode, true).await;
        let article_id = 9_970_051u64 + u64::from(mode == OutputMode::FolderAndCbz);
        let path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![harness.site.url(&path)];
        harness.site.publish(&article);
        let gate = harness.site.hold_response(&path);
        let submitted =
            submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
        let database = harness.database_path();
        wait_for_condition("staging folder is created", || {
            try_staging_folder(&database, &submitted.id).is_some_and(|staging| staging.is_dir())
        })
        .await;
        let staging_parent = root.join(".hentaipaw-staging");
        std::fs::write(staging_parent.join("keep.txt"), b"block parent cleanup")
            .expect("write parent cleanup blocker");
        gate.release();

        let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            completed.error
        );
        let staging = staging_folder(&database, &submitted.id);
        assert!(
            !staging.exists(),
            "{mode:?}: the staging folder was moved into the final folder"
        );
        harness.close().await;
        std::fs::remove_file(staging_parent.join("keep.txt"))
            .expect("remove the parent cleanup blocker");
        assert_eq!(list_dir_sorted(&staging_parent), Vec::<String>::new());

        harness.open().await;
        wait_for_condition("next start removes the empty staging parent", || {
            !staging_parent.exists()
        })
        .await;
        harness.close().await;
    }
}

/// 시작 정리가 백그라운드에서 도는 동안 새 다운로드가 staging을 만들 수 있다.
/// 정리는 새 작업의 staging이나 그것을 담은 부모 폴더를 지우지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_staging_cleanup_keeps_a_new_downloads_staging_while_it_runs() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "{id}", OutputMode::Cbz, false).await;
    let leftover_id = 9_970_081u64;
    let (_leftover, old_staging, handle) = leave_completed_cbz_staging(&harness, leftover_id).await;
    harness.close().await;
    drop(handle);
    assert!(old_staging.exists());
    let staging_parent = root.join(".hentaipaw-staging");

    let new_id = 9_970_082u64;
    let new_paths = publish_slides(&harness.site, new_id, &[VALID_WEBP, VALID_PNG]);
    let new_gate = harness.site.hold_response(&new_paths[0]);
    harness.open().await;
    let new_job = submit_one_article(harness.engine(), &article_url(&harness.site, new_id)).await;
    let database = harness.database_path();
    wait_for_condition("new job's staging folder is created", || {
        try_staging_folder(&database, &new_job.id).is_some_and(|staging| staging.is_dir())
    })
    .await;
    let new_staging = staging_folder(&database, &new_job.id);
    wait_for_condition("startup cleanup finishes the old staging", || {
        !old_staging.exists()
    })
    .await;
    assert!(
        new_staging.is_dir(),
        "cleanup must not delete the new job's staging"
    );
    assert!(
        staging_parent.is_dir(),
        "cleanup must not remove the parent holding the new staging"
    );

    new_gate.release();
    let new_done = wait_for_terminal(harness.engine(), &new_job.id).await;
    assert_eq!(
        new_done.status,
        JobStatus::Completed,
        "{:?}",
        new_done.error
    );
    assert_slide_only_archive(
        &root.join(format!("{new_id}.cbz")),
        &[VALID_WEBP, VALID_PNG],
    );
    wait_for_condition("new download staging cleanup", || !staging_parent.exists()).await;
    let mut expected_root = vec![format!("{leftover_id}.cbz"), format!("{new_id}.cbz")];
    expected_root.sort();
    assert_eq!(list_dir_sorted(&root), expected_root);
    harness.close().await;
}

/// 시작 정리가 백그라운드에서 도는 동안 실패 작업을 재시도하거나 처음부터
/// 다시 받아도 새 staging을 지우지 않고 완료한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_staging_cleanup_keeps_retried_and_restarted_staging() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    use_durable_settings(&harness, "{id}", OutputMode::Cbz, false).await;
    let database = harness.database_path();

    // 재시도와 처음부터 다시 받기 대상이 될 실패 작업 둘. 두 번째 Slide가 500이다.
    let retry_id = 9_970_091u64;
    let retry_paths = publish_slides(&harness.site, retry_id, &[VALID_WEBP, VALID_PNG]);
    harness
        .site
        .serve(&retry_paths[1], TestResponse::status(500));
    let retried = submit_one_article(harness.engine(), &article_url(&harness.site, retry_id)).await;
    assert_eq!(
        wait_for_terminal(harness.engine(), &retried.id)
            .await
            .status,
        JobStatus::Failed
    );
    let retried_staging = staging_folder(&database, &retried.id);
    assert!(retried_staging.join("001.webp").is_file());

    let start_over_id = 9_970_092u64;
    let start_over_paths = publish_slides(&harness.site, start_over_id, &[VALID_WEBP, VALID_PNG]);
    harness
        .site
        .serve(&start_over_paths[1], TestResponse::status(500));
    let restarted =
        submit_one_article(harness.engine(), &article_url(&harness.site, start_over_id)).await;
    assert_eq!(
        wait_for_terminal(harness.engine(), &restarted.id)
            .await
            .status,
        JobStatus::Failed
    );
    let restarted_staging = staging_folder(&database, &restarted.id);
    assert!(restarted_staging.join("001.webp").is_file());

    let leftover_id = 9_970_093u64;
    let (_leftover, leftover_staging, handle) =
        leave_completed_cbz_staging(&harness, leftover_id).await;
    harness.close().await;
    drop(handle);
    assert!(leftover_staging.exists());

    harness
        .site
        .serve(&retry_paths[1], TestResponse::bytes(VALID_PNG.to_vec()));
    harness.site.serve(
        &start_over_paths[1],
        TestResponse::bytes(VALID_PNG.to_vec()),
    );

    harness.open().await;
    harness
        .engine()
        .retry_job(&retried.id)
        .await
        .expect("retry the failed job");
    harness
        .engine()
        .start_over_job(&restarted.id)
        .await
        .expect("start over the failed job");
    let retried_done = wait_for_terminal(harness.engine(), &retried.id).await;
    assert_eq!(
        retried_done.status,
        JobStatus::Completed,
        "{:?}",
        retried_done.error
    );
    let restarted_done = wait_for_terminal(harness.engine(), &restarted.id).await;
    assert_eq!(
        restarted_done.status,
        JobStatus::Completed,
        "{:?}",
        restarted_done.error
    );

    let retry_archive = root.join(format!("{retry_id}.cbz"));
    let start_over_archive = root.join(format!("{start_over_id}.cbz"));
    assert_eq!(
        retried_done.output_archive.as_deref(),
        Some(retry_archive.as_path())
    );
    assert_eq!(
        restarted_done.output_archive.as_deref(),
        Some(start_over_archive.as_path())
    );
    assert_slide_only_archive(&retry_archive, &[VALID_WEBP, VALID_PNG]);
    assert_slide_only_archive(&start_over_archive, &[VALID_WEBP, VALID_PNG]);
    wait_for_condition("retried and restarted staging cleanup", || {
        !retried_staging.exists() && !restarted_staging.exists()
    })
    .await;
    assert!(!retried_staging.exists());
    assert!(!restarted_staging.exists());
    wait_for_condition("startup cleanup of completed leftover staging", || {
        !leftover_staging.exists()
    })
    .await;
    wait_for_condition("all staging parents removed", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let mut expected_root = vec![
        format!("{retry_id}.cbz"),
        format!("{start_over_id}.cbz"),
        format!("{leftover_id}.cbz"),
    ];
    expected_root.sort();
    assert_eq!(list_dir_sorted(&root), expected_root);
    harness.close().await;
}

fn utf16_units(path: &Path) -> usize {
    path.to_string_lossy().encode_utf16().count()
}

/// `.cbz` 최종 경로와 staging의 `.cbz.part` 경로까지 UTF-16 절대 경로 240,
/// 구간 255 예산 안에 들어가고 긴 제목은 예산에 맞게 줄어 실제로 저장된다.
#[tokio::test]
async fn cbz_and_temporary_archive_paths_stay_within_the_utf16_budget() {
    let title = "아주 긴 제목".repeat(80);
    for mode in [OutputMode::Cbz, OutputMode::FolderAndCbz] {
        let mut harness = DurableHarness::start_pristine().await;
        let mut root = harness.default_download_root.clone();
        while utf16_units(&root) < 126 {
            let remaining = 126 - utf16_units(&root);
            let add = (remaining - 1).clamp(1, 24);
            root.push("r".repeat(add));
        }
        harness.default_download_root = root.clone();
        harness.open().await;
        use_durable_settings(&harness, "[{artist}] {title} ({id})", mode, true).await;
        let article_id = 9_960_001u64 + u64::from(mode == OutputMode::FolderAndCbz);
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut article = TestArticle::new(article_id);
        article.title = title.clone();
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);
        let submitted =
            submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
        let job = wait_for_terminal(harness.engine(), &submitted.id).await;
        assert_eq!(
            job.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            job.error
        );
        let archive = output_archive(&job);
        let archive_units = utf16_units(&archive);
        assert!(
            archive_units <= 240,
            "{mode:?}: .cbz path uses {archive_units} UTF-16 units: {}",
            archive.display()
        );
        let archive_name = archive.file_name().expect("archive file name");
        assert!(
            archive_name.to_string_lossy().encode_utf16().count() <= 255,
            "{mode:?}: archive segment exceeds 255 UTF-16 units"
        );
        assert!(archive_name.to_string_lossy().ends_with(".cbz"));
        assert!(archive.is_file());
        let base = if let Some(folder) = &job.output_folder {
            assert!(folder.is_dir());
            assert!(utf16_units(folder) <= 240);
            folder.clone()
        } else {
            let text = archive.to_string_lossy();
            PathBuf::from(text.strip_suffix(".cbz").expect("archive has .cbz suffix"))
        };
        assert_eq!(
            archive,
            PathBuf::from(format!("{}.cbz", base.to_string_lossy())),
            "{mode:?}: archive and folder share the base name"
        );
        assert!(
            base.file_name()
                .expect("base name")
                .to_string_lossy()
                .encode_utf16()
                .count()
                <= 255
        );
        assert!(
            !base
                .file_name()
                .expect("base name")
                .to_string_lossy()
                .contains(&title),
            "{mode:?}: the long title must have been truncated to fit the budget"
        );
        let staging = staging_folder(&harness.database_path(), &submitted.id);
        let part = staging.join("archive.cbz.part");
        let slide_part = staging.join("001.webp.part");
        assert!(
            utf16_units(&part) <= 240,
            "{mode:?}: staging archive part path uses {} UTF-16 units: {}",
            utf16_units(&part),
            part.display()
        );
        assert!(
            utf16_units(&slide_part) <= 240,
            "{mode:?}: staging Slide part path uses {} UTF-16 units: {}",
            utf16_units(&slide_part),
            slide_part.display()
        );
        assert_archive_contents(&archive, &[VALID_WEBP]);
        harness.close().await;
    }
}

/// 템플릿이 하위 폴더를 만들 때도 폴더와 `.cbz`는 같은 위치에서 같은 기본
/// 이름을 쓰고, 나머지 항목은 없다.
#[tokio::test]
async fn both_outputs_share_a_nested_output_location_and_base_name() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(
        &harness,
        "by-artist/{artist}/{title} ({id})",
        OutputMode::FolderAndCbz,
        true,
    )
    .await;
    let article_id = 9_960_101u64;
    let mut article = TestArticle::new(article_id);
    article.title = "Nested Output".to_string();
    article.artists = vec![(1, "Sample Artist".to_string())];
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    let expected_base = root
        .join("by-artist")
        .join("Sample Artist")
        .join("Nested Output (9960101)");
    assert_eq!(job.output_folder.as_deref(), Some(expected_base.as_path()));
    assert_eq!(
        job.output_archive.as_deref(),
        Some(naming_archive_path(&expected_base).as_path())
    );
    wait_for_condition("nested output staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&root), vec!["by-artist"]);
    assert_folder_contents(&expected_base, &[VALID_WEBP]);
    assert_archive_contents(&naming_archive_path(&expected_base), &[VALID_WEBP]);
    harness.engine.shutdown().await;
}
