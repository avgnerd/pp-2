//! 공개 인터페이스로 관찰하는 **Slide** staging과 최종 폴더 공개 계약.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::support::{
    create_directory_junction, list_dir_sorted, open_handle_blocking_rename, request_count,
    slide_facts, staging_folder, stored_paths, submit_one_article, wait_for_condition,
    wait_for_job, wait_for_terminal, DurableHarness, TestArticle, TestResponse, STALL_TIMEOUT,
    VALID_JPEG, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{ErrorCode, JobProgress, JobStatus};

fn publish_slides(harness: &DurableHarness, article_id: u64, slides: &[&[u8]]) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for (offset, bytes) in slides.iter().enumerate() {
        let path = format!("/cdn/{article_id}/{}.webp", offset + 1);
        harness
            .site
            .serve(&path, TestResponse::bytes(bytes.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
        paths.push(path);
    }
    harness.site.publish(&article);
    paths
}

fn article_url(harness: &DurableHarness, article_id: u64) -> String {
    harness.site.url(&format!("/articles/{article_id}"))
}

#[tokio::test]
async fn stages_slides_with_crc_records_and_publishes_only_after_all_succeed() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_101u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_JPEG, VALID_PNG]);
    let gate_two = harness.site.hold_response(&paths[1]);
    let gate_three = harness.site.hold_response(&paths[2]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;

    let one = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(3)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    assert!(one.output_folder.is_none());
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let final_folder = harness.default_download_root.join(article_id.to_string());
    assert!(
        !final_folder.exists(),
        "첫 Slide만 검증된 동안 최종 폴더가 있으면 안 된다"
    );
    assert_eq!(list_dir_sorted(&staging), vec!["001.webp"]);
    assert_eq!(
        std::fs::read(staging.join("001.webp")).expect("read staged Slide"),
        VALID_WEBP
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts.len(), 3);
    // IEEE CRC-32 값은 Python zlib으로 독립 계산한 상수다.
    assert_eq!(facts[0].byte_count, Some(62));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!((facts[1].byte_count, facts[1].crc32), (None, None));
    assert_eq!((facts[2].byte_count, facts[2].crc32), (None, None));

    gate_two.release();
    let two = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 2
            && job.progress.total == Some(3)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    assert!(two.output_folder.is_none());
    assert!(!final_folder.exists());
    assert_eq!(list_dir_sorted(&staging), vec!["001.webp", "002.webp"]);
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts[1].byte_count, Some(223));
    assert_eq!(facts[1].crc32, Some(0x79f3_3178));
    assert_eq!((facts[2].byte_count, facts[2].crc32), (None, None));

    gate_three.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(final_folder.as_path())
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 3,
            total: Some(3),
            bytes_per_second: None,
        }
    );
    assert_eq!(
        list_dir_sorted(&final_folder),
        vec![
            "001.webp",
            "002.webp",
            "003.webp",
            "ComicInfo.xml",
            "info.json"
        ]
    );
    for (name, expected) in [
        ("001.webp", VALID_WEBP),
        ("002.webp", VALID_JPEG),
        ("003.webp", VALID_PNG),
    ] {
        assert_eq!(
            std::fs::read(final_folder.join(name)).expect("read published Slide"),
            expected
        );
    }
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts[2].byte_count, Some(96));
    assert_eq!(facts[2].crc32, Some(0x1b75_1e8a));
    assert!(!staging.exists(), "옮긴 staging 폴더는 남지 않는다");
    wait_for_condition("완료 기록 뒤 빈 staging 부모 정리", || {
        !harness
            .default_download_root
            .join(".hentaipaw-staging")
            .exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&harness.default_download_root),
        vec![article_id.to_string()],
        ".hentaipaw-staging이 비었으면 지운다"
    );
    harness.close().await;
}

#[tokio::test]
async fn never_overwrites_an_existing_final_path_and_uses_numbered_names() {
    #[derive(Clone, Copy)]
    enum Existing {
        File,
        EmptyFolder,
        FolderWithFiles,
        FileAndNumberedFolder,
    }
    for (index, scenario) in [
        Existing::File,
        Existing::EmptyFolder,
        Existing::FolderWithFiles,
        Existing::FileAndNumberedFolder,
    ]
    .into_iter()
    .enumerate()
    {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let article_id = 9_600_200 + index as u64;
        let root = harness.default_download_root.clone();
        std::fs::create_dir_all(&root).expect("create download root");
        let base = root.join(article_id.to_string());
        let numbered = root.join(format!("{article_id} (2)"));
        let expected_folder = match scenario {
            Existing::File => {
                std::fs::write(&base, b"existing file").expect("create existing file");
                numbered.clone()
            }
            Existing::EmptyFolder => {
                std::fs::create_dir(&base).expect("create empty folder");
                numbered.clone()
            }
            Existing::FolderWithFiles => {
                std::fs::create_dir_all(base.join("nested")).expect("create existing folder");
                std::fs::write(base.join("keep.txt"), b"keep me").expect("write keep file");
                std::fs::write(base.join("nested").join("keep2.txt"), b"keep nested")
                    .expect("write nested keep file");
                numbered.clone()
            }
            Existing::FileAndNumberedFolder => {
                std::fs::write(&base, b"existing file").expect("create existing file");
                std::fs::create_dir(&numbered).expect("create empty numbered folder");
                root.join(format!("{article_id} (3)"))
            }
        };
        publish_slides(&harness, article_id, &[VALID_WEBP]);
        let submitted =
            submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
        let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
        assert_eq!(
            completed.output_folder.as_deref(),
            Some(expected_folder.as_path()),
            "이미 있는 최종 경로는 건너뛰고 비어 있는 다음 이름을 써야 한다"
        );
        assert_eq!(
            std::fs::read(expected_folder.join("001.webp")).expect("read published Slide"),
            VALID_WEBP
        );
        match scenario {
            Existing::File => {
                assert_eq!(
                    std::fs::read(&base).expect("read existing file"),
                    b"existing file"
                );
            }
            Existing::EmptyFolder => {
                assert!(list_dir_sorted(&base).is_empty());
            }
            Existing::FolderWithFiles => {
                assert_eq!(
                    std::fs::read(base.join("keep.txt")).expect("read keep file"),
                    b"keep me"
                );
                assert_eq!(
                    std::fs::read(base.join("nested").join("keep2.txt"))
                        .expect("read nested keep file"),
                    b"keep nested"
                );
                assert_eq!(list_dir_sorted(&base), vec!["keep.txt", "nested"]);
            }
            Existing::FileAndNumberedFolder => {
                assert_eq!(
                    std::fs::read(&base).expect("read existing file"),
                    b"existing file"
                );
                assert!(list_dir_sorted(&numbered).is_empty());
            }
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn brief_sharing_violation_during_publication_succeeds_after_release() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_301u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;
    let final_folder = stored_paths(&harness.database_path(), &submitted.id)
        .1
        .expect("recorded final folder");
    assert!(
        !final_folder.exists(),
        "핸들이 이동을 막는 동안에는 최종 폴더가 있으면 안 된다"
    );
    // 이름 바꾸기가 한 번 이상 실제로 공유 위반으로 실패하도록 잠시 핸들을 쥔다.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !final_folder.exists(),
        "공유 위반이 풀리기 전에는 최종 폴더가 생기면 안 된다"
    );
    drop(handle);
    let completed = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(harness.engine(), &submitted.id),
    )
    .await
    .expect("핸들을 놓은 뒤 재시도가 성공해야 한다");
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(final_folder.as_path())
    );
    assert_eq!(
        list_dir_sorted(&final_folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert!(!staging.exists());
    harness.close().await;
}

#[tokio::test]
async fn brief_sharing_violation_during_slide_rename_retries_and_succeeds() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_304u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 0
            && job.progress.total == Some(1)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging 폴더 생성", || staging.is_dir()).await;
    // 검증 기록이 없는 기존 `<파일 이름>`을 핸들로 막아 `.part` 이름 바꾸기를
    // 공유 위반으로 만든다. 이 파일은 이 작업이 정리해도 되는 대상이다.
    let target = staging.join("001.webp");
    std::fs::write(&target, b"stale unverified target").expect("write stale target");
    let handle = open_handle_blocking_rename(&target);
    gate.release();
    let part = staging.join("001.webp.part");
    wait_for_condition("Slide 1 .part 쓰기 완료", || {
        std::fs::metadata(&part)
            .map(|metadata| metadata.len() == VALID_WEBP.len() as u64)
            .unwrap_or(false)
    })
    .await;
    let facts_while_blocked = slide_facts(&harness.database_path(), &submitted.id);
    assert!(
        facts_while_blocked[0].byte_count.is_none(),
        "DB 기록은 Slide 이름 바꾸기 뒤에만 남아야 한다"
    );
    // 첫 이름 바꾸기 시도가 실제 공유 위반으로 실패하도록 잠시 핸들을 쥔다.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        std::fs::read(&target).expect("read blocked target"),
        b"stale unverified target"
    );
    drop(handle);
    let completed = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(harness.engine(), &submitted.id),
    )
    .await
    .expect("Slide 이름 바꾸기 재시도가 성공해야 한다");
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp")).expect("read published Slide"),
        VALID_WEBP
    );
    assert!(!staging.exists());
    harness.close().await;
}

#[tokio::test]
async fn persistent_sharing_violation_fails_with_io_error_after_bounded_retry() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_302u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;
    let final_folder = stored_paths(&harness.database_path(), &submitted.id)
        .1
        .expect("recorded final folder");
    let started = Instant::now();
    let failed = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(harness.engine(), &submitted.id),
    )
    .await
    .expect("공유 위반 재시도 한도 뒤에는 실패해야 한다");
    let elapsed = started.elapsed();
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(final_folder.to_string_lossy().as_ref())
    );
    assert_eq!(error.slide_index, None);
    assert!(
        elapsed >= Duration::from_millis(2500),
        "공유 위반 재시도는 3초 한도를 거의 다 써야 한다: {elapsed:?}"
    );
    assert!(failed.output_folder.is_none());
    assert!(
        !final_folder.exists(),
        "실패한 공개는 최종 폴더를 만들면 안 된다"
    );
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "실패한 작업의 staging은 남긴다"
    );
    assert!(
        staging.parent().expect("staging parent").is_dir(),
        ".hentaipaw-staging은 남긴다"
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0].byte_count, Some(62));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!(facts[1].byte_count, Some(62));
    assert_eq!(facts[1].crc32, Some(0xe2b4_8d03));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 2,
            total: Some(2),
            bytes_per_second: None,
        }
    );
    drop(handle);
    harness.close().await;
}

#[tokio::test]
async fn rechooses_and_records_the_next_name_when_a_target_appears_before_the_move() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_303u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;
    let first_choice = stored_paths(&harness.database_path(), &submitted.id)
        .1
        .expect("recorded final folder");
    // 기록한 뒤 이동하기 전에 다른 쪽에서 같은 이름을 만든다.
    std::fs::write(&first_choice, b"appeared after recording").expect("create competing target");
    drop(handle);
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next_name = harness
        .default_download_root
        .join(format!("{article_id} (2)"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(next_name.as_path())
    );
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).1,
        Some(next_name.clone()),
        "다음 이름을 고른 뒤 DB에 다시 기록해야 한다"
    );
    assert_eq!(
        std::fs::read(&first_choice).expect("read competing target"),
        b"appeared after recording",
        "그 사이 생긴 대상은 건드리면 안 된다"
    );
    assert_eq!(
        list_dir_sorted(&next_name),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert!(!staging.exists());
    harness.close().await;
}

#[tokio::test]
async fn final_size_recheck_clears_the_mismatched_record_and_fails_with_slide_details() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_401u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let slide_one = staging.join("001.webp");
    let mut truncated = std::fs::read(&slide_one).expect("read staged Slide 1");
    truncated.truncate(10);
    std::fs::write(&slide_one, &truncated).expect("truncate staged Slide 1");
    gate.release();
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;

    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(
        !error
            .message
            .chars()
            .any(|character| ('가'..='힣').contains(&character)),
        "크기 불일치 오류 문구는 한글 없이 영어여야 한다: {}",
        error.message
    );
    assert_eq!(
        error.path.as_deref(),
        Some(slide_one.to_string_lossy().as_ref()),
        "불일치한 staging Slide 경로를 실어야 한다"
    );
    assert_eq!(error.slide_index, Some(1));
    assert!(
        failed.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    assert!(!harness
        .default_download_root
        .join(article_id.to_string())
        .exists());
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp"],
        "실패한 작업의 staging은 남긴다"
    );
    assert_eq!(
        std::fs::read(&slide_one).expect("read mismatched Slide"),
        truncated,
        "불일치 파일 자체는 이 단계에서 지우지 않는다"
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(
        (facts[0].byte_count, facts[0].crc32),
        (None, None),
        "불일치한 Slide의 검증 기록을 지워야 한다"
    );
    assert_eq!(facts[1].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[1].crc32, Some(0xe2b4_8d03));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 1,
            total: Some(2),
            bytes_per_second: None,
        }
    );
    harness.close().await;
}

#[tokio::test]
async fn leaves_a_non_empty_staging_parent_in_place() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_402u64;
    let staging_parent = harness.default_download_root.join(".hentaipaw-staging");
    std::fs::create_dir_all(&staging_parent).expect("create staging parent");
    std::fs::write(staging_parent.join("keep.txt"), b"unknown parent file")
        .expect("write unknown parent file");
    publish_slides(&harness, article_id, &[VALID_WEBP]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        list_dir_sorted(&staging_parent),
        vec!["keep.txt"],
        "비어 있지 않은 .hentaipaw-staging은 지우지 않는다"
    );
    assert_eq!(
        std::fs::read(staging_parent.join("keep.txt")).expect("read unknown parent file"),
        b"unknown parent file"
    );
    let final_folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&final_folder),
        vec!["001.webp", "ComicInfo.xml", "info.json"],
        "작업 staging 안의 내용은 최종 폴더로 옮긴다"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_junction_staging_parent_blocks_a_fresh_job_without_touching_its_target() {
    let mut harness = DurableHarness::start().await;
    std::fs::create_dir_all(&harness.default_download_root).expect("create download root");
    let target = harness
        .default_download_root
        .with_file_name("junction-staging-target");
    std::fs::create_dir_all(&target).expect("create junction target");
    let link = harness.default_download_root.join(".hentaipaw-staging");
    create_directory_junction(&link, &target);
    harness.open().await;

    let article_id = 9_600_501u64;
    publish_slides(&harness, article_id, &[VALID_WEBP]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;

    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(link.to_string_lossy().as_ref()),
        "거부한 연결 폴더 경로를 실어야 한다"
    );
    assert!(failed.output_folder.is_none());
    assert!(
        list_dir_sorted(&target).is_empty(),
        "연결 폴더 대상 안에 staging 폴더를 만들면 안 된다"
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .expect("inspect junction")
            .file_type()
            .is_symlink(),
        "연결 폴더 자체는 지우지 않는다"
    );
    assert!(!harness
        .default_download_root
        .join(article_id.to_string())
        .exists());
    assert_eq!(
        request_count(&harness.site, &format!("/cdn/{article_id}/1.webp")),
        0,
        "연결 폴더를 거부하면 Slide를 요청하지 않는다"
    );

    std::fs::remove_dir(&link).expect("remove junction before cleanup");
    harness.close().await;
}

#[tokio::test]
async fn writing_a_slide_does_not_modify_a_hard_linked_part_file() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_502u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging 폴더 생성", || staging.is_dir()).await;

    let victim = harness
        .default_download_root
        .with_file_name("hard-link-victim.bin");
    std::fs::write(&victim, b"unrelated file through a hard link").expect("write victim");
    std::fs::hard_link(&victim, staging.join("001.webp.part"))
        .expect("create hard link at part path");

    gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        std::fs::read(&victim).expect("read victim"),
        b"unrelated file through a hard link",
        "남아 있는 .part를 새 파일로 만들지 않으면 하드 링크 너머의 파일 내용이 바뀐다"
    );
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp")).expect("read published Slide"),
        VALID_WEBP
    );
    harness.close().await;
}

#[tokio::test]
async fn a_slide_write_refuses_a_staging_folder_replaced_by_a_junction() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_503u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging 폴더 생성", || staging.is_dir()).await;

    let moved = harness
        .default_download_root
        .with_file_name("moved-staging");
    std::fs::rename(&staging, &moved).expect("move staging folder aside");
    let target = harness
        .default_download_root
        .with_file_name("junction-write-target");
    std::fs::create_dir_all(&target).expect("create junction target");
    create_directory_junction(&staging, &target);

    gate.release();
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(staging.to_string_lossy().as_ref()),
        "Slide를 쓰기 직전에 거부한 staging 경로를 실어야 한다"
    );
    assert!(
        list_dir_sorted(&target).is_empty(),
        "연결 폴더 대상 안에 Slide를 쓰면 안 된다"
    );
    assert!(
        std::fs::symlink_metadata(&staging)
            .expect("inspect junction")
            .file_type()
            .is_symlink(),
        "연결 폴더 자체는 지우지 않는다"
    );
    assert!(list_dir_sorted(&moved).is_empty());
    assert!(failed.output_folder.is_none());

    std::fs::remove_dir(&staging).expect("remove junction before cleanup");
    harness.close().await;
}

/// 이동 재시도가 공유 위반으로 막힌 동안 Slide 2를 `damage`로 바꾼 뒤,
/// 다음 이동 시도가 불일치로 실패하는지 확인한다.
async fn assert_damaged_slide_during_publish_retry_fails_as_a_mismatch(
    damage: impl FnOnce(&Path, &Path),
    expected_slide_two: Option<Vec<u8>>,
) {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_504u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;
    let recorded_final = stored_paths(&harness.database_path(), &submitted.id)
        .1
        .expect("recorded final folder");
    // 첫 이름 바꾸기 시도가 공유 위반으로 막힌 뒤 다음 시도가 시작되기 전에
    // Slide 2를 바꾼다.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!recorded_final.exists());
    let test_root = harness
        .default_download_root
        .parent()
        .expect("download root has a test temp parent");
    damage(&staging.join("002.webp"), test_root);

    let failed = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(harness.engine(), &submitted.id),
    )
    .await
    .expect("재시도 중 바뀐 Slide는 불일치로 실패해야 한다");
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(staging.join("002.webp").to_string_lossy().as_ref())
    );
    assert_eq!(error.slide_index, Some(2));
    assert!(failed.output_folder.is_none());
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(
        (facts[1].byte_count, facts[1].crc32),
        (None, None),
        "불일치한 Slide 2의 검증 기록을 지워야 한다"
    );
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 1,
            total: Some(2),
            bytes_per_second: None,
        },
        "메모리 진행률도 지운 기록에 맞춰야 한다"
    );
    assert!(
        !recorded_final.exists(),
        "불일치가 발견되면 공개하면 안 된다"
    );
    match expected_slide_two {
        None => {
            assert_eq!(
                list_dir_sorted(&staging),
                vec!["001.webp", "ComicInfo.xml", "info.json"]
            );
            assert!(
                error.message.contains("could not read the file"),
                "사라진 파일은 읽지 못한 불일치여야 한다: {}",
                error.message
            );
        }
        Some(bytes) => {
            assert_eq!(
                list_dir_sorted(&staging),
                vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
            );
            assert_eq!(
                std::fs::read(staging.join("002.webp")).expect("read resized Slide 2"),
                bytes
            );
            assert!(
                error
                    .message
                    .contains(&format!("actual size {} bytes", bytes.len())),
                "길이만 바뀐 파일은 크기 불일치여야 한다: {}",
                error.message
            );
        }
    }
    drop(handle);
    harness.close().await;
}

#[tokio::test]
async fn a_slide_removed_during_publish_retry_fails_as_a_mismatch() {
    assert_damaged_slide_during_publish_retry_fails_as_a_mismatch(
        |slide_two, test_root| {
            // 지우는 도중 엔진의 크기 확인이 Windows 접근 거부(os error 5)를 보지 않도록,
            // staging과 .hentaipaw-staging 밖의 시험 임시 폴더로 옮긴다.
            let moved = test_root.join("removed-slide-during-publish-retry.webp");
            std::fs::rename(slide_two, moved).expect("move staged Slide 2 out during retry");
        },
        None,
    )
    .await;
}

#[tokio::test]
async fn a_slide_resized_during_publish_retry_fails_as_a_mismatch() {
    let resized = VALID_WEBP[..10].to_vec();
    let expected = resized.clone();
    assert_damaged_slide_during_publish_retry_fails_as_a_mismatch(
        move |slide_two, _| {
            // 이동 재시도 직전의 크기 확인과 겹쳐 truncate 뒤 0바이트 중간 상태가
            // 보이지 않도록, 바뀐 길이의 파일을 먼저 만든 뒤 원자적으로 바꿔 끼운다.
            let replacement = slide_two.with_extension("webp.tmp");
            std::fs::write(&replacement, resized).expect("write resized staged Slide 2");
            std::fs::rename(&replacement, slide_two)
                .expect("atomically replace staged Slide 2 during retry");
        },
        Some(expected),
    )
    .await;
}

/// 엔진의 이름 바꾸기 시도와 겹쳐 생기는 순간적인 Windows 공유 위반만
/// 짧게 다시 시도한다. 엔진의 공유 위반 재시도 예산은 3초이므로 그보다
/// 먼저 끝나는 1초까지만 기다리고, 계속되면 시험 실패다.
fn rename_for_test_swap(source: &Path, target: &Path) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut delay = Duration::from_millis(5);
    loop {
        match std::fs::rename(source, target) {
            Ok(()) => return,
            Err(error) if is_transient_rename_conflict(&error) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "staging 바꿔치기 이름 바꾸기 {} -> {}가 계속 접근 거부된다: {error}",
                    source.display(),
                    target.display()
                );
                std::thread::sleep(delay.min(remaining));
                delay = (delay * 2).min(Duration::from_millis(50));
            }
            Err(error) => panic!(
                "staging 바꿔치기 이름 바꾸기 {} -> {} 실패: {error}",
                source.display(),
                target.display()
            ),
        }
    }
}

fn is_transient_rename_conflict(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        matches!(error.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

/// 이름 바꾸기 재시도 중 staging 폴더를 연결 폴더로 바꿔치기하는 한 번의
/// 시나리오. 연결 폴더가 놓인 뒤의 재시도가 staging 폴더 자체를 경로로
/// 거부했으면 `true`, 두 이름 바꾸기 사이에 폴더가 없던 순간을 본 이름
/// 바꾸기 실패이거나 바꿔치기가 늦어 연결 폴더를 보기 전에 공유 위반 재시도
/// 예산을 다 쓴 실패면 `false`를 돌려준다. 그 밖의 결과는 즉시 단언 실패한다.
async fn run_slide_rename_retry_scenario() -> bool {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_507u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging 폴더 생성", || staging.is_dir()).await;

    // 검증 기록이 없는 기존 대상 파일을 읽기 전용으로 두어 `.part` 이름
    // 바꾸기를 공유 위반(오류 5)으로 막는다. 핸들이 없으므로 폴더는 옮길 수 있다.
    let stale_target = staging.join("001.webp");
    std::fs::write(&stale_target, b"stale unverified target").expect("write stale target");
    let original_permissions = std::fs::metadata(&stale_target)
        .expect("inspect stale target")
        .permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&stale_target, permissions).expect("make stale target read-only");

    let junction_target = harness
        .default_download_root
        .with_file_name("slide-rename-junction-target");
    std::fs::create_dir_all(&junction_target).expect("create junction target");
    std::fs::write(junction_target.join("keep.txt"), b"keep me").expect("write sentinel");
    let swap_link = harness
        .default_download_root
        .with_file_name("slide-rename-swap-link");
    create_directory_junction(&swap_link, &junction_target);

    gate.release();
    let part = staging.join("001.webp.part");
    wait_for_condition("Slide 1 .part 쓰기 완료", || {
        std::fs::metadata(&part)
            .map(|metadata| metadata.len() == VALID_WEBP.len() as u64)
            .unwrap_or(false)
    })
    .await;
    // 이름 바꾸기 재시도가 진행 중일 때 staging을 연결 폴더로 바꾼다.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let moved = harness
        .default_download_root
        .with_file_name("slide-rename-moved-staging");
    rename_for_test_swap(&staging, &moved);
    rename_for_test_swap(&swap_link, &staging);

    let failed = tokio::time::timeout(
        STALL_TIMEOUT,
        wait_for_terminal(harness.engine(), &submitted.id),
    )
    .await
    .expect("연결 폴더로 바뀐 staging의 재시도는 멈춰야 한다");
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(failed.output_folder.is_none());
    assert_eq!(list_dir_sorted(&junction_target), vec!["keep.txt"]);
    assert_eq!(
        std::fs::read(junction_target.join("keep.txt")).expect("read sentinel"),
        b"keep me"
    );
    assert!(
        std::fs::symlink_metadata(&staging)
            .expect("inspect junction")
            .file_type()
            .is_symlink(),
        "연결 폴더 자체는 지우지 않는다"
    );
    assert_eq!(
        std::fs::read(moved.join("001.webp")).expect("read moved target"),
        b"stale unverified target"
    );
    assert_eq!(
        std::fs::read(moved.join("001.webp.part")).expect("read moved part"),
        VALID_WEBP
    );
    assert_eq!(
        list_dir_sorted(&moved),
        vec!["001.webp", "001.webp.part"],
        "옮겨 둔 staging에는 원래 대상과 .part만 남아야 한다"
    );
    assert!(!harness
        .default_download_root
        .join(article_id.to_string())
        .exists());
    let slide_target = staging.join("001.webp");
    let junction_rejected = if error.path.as_deref() == Some(staging.to_string_lossy().as_ref()) {
        // 연결 폴더가 놓인 뒤의 재시도가 staging 폴더 자체를 경로로 거부했다.
        assert_eq!(
            error.message,
            format!(
                "The staging folder {} is a symbolic link or junction.",
                staging.display()
            ),
            "staging 경로를 실은 오류는 연결 폴더 거부뿐이어야 한다: {error:?}"
        );
        assert_eq!(
            error.slide_index, None,
            "연결 폴더 거부는 Slide 이름 바꾸기 오류가 아니다: {error:?}"
        );
        true
    } else {
        // 두 이름 바꾸기 사이에 staging 폴더가 없는 순간을 본 경우나
        // 바꿔치기가 늦어 연결 폴더를 보기 전에 공유 위반 재시도 예산을
        // 다 쓴 경우에만 다시 만든다. 그 밖의 001.webp 오류는 즉시 실패한다.
        assert_eq!(
            error.path.as_deref(),
            Some(slide_target.to_string_lossy().as_ref()),
            "연결 폴더 거부나 두 이름 바꾸기 사이의 폴더 없음이 아닌 다른 경로를 보고하면 안 된다: {error:?}"
        );
        let rename_prefix = format!("Could not rename Slide 1 to {}: ", slide_target.display());
        if let Some(detail) = error.message.strip_prefix(&rename_prefix) {
            assert!(
                detail.ends_with("(os error 3)"),
                "두 이름 바꾸기 사이에 staging 폴더가 없어서 난 경로 없음 오류만 다시 만든다: {error:?}"
            );
            assert_eq!(
                error.slide_index,
                Some(1),
                "폴더 없음 결과는 Slide 1 이름 바꾸기 실패여야 한다: {error:?}"
            );
            false
        } else {
            let sharing_prefix = format!(
                "Could not rename Slide 1 to {} after retrying Windows sharing violations for 3 seconds: ",
                slide_target.display()
            );
            assert!(
                error.message.starts_with(&sharing_prefix)
                    && error.message.ends_with("(os error 5)"),
                "두 이름 바꾸기 사이의 폴더 없음이나 연결 폴더를 보기 전 공유 위반 재시도 예산 소진만 다시 만든다: {error:?}"
            );
            assert_eq!(
                error.slide_index,
                Some(1),
                "재시도 예산 소진 결과는 Slide 1 이름 바꾸기 실패여야 한다: {error:?}"
            );
            false
        }
    };

    std::fs::set_permissions(moved.join("001.webp"), original_permissions)
        .expect("restore the original permissions for cleanup");
    std::fs::remove_dir(&staging).expect("remove junction before cleanup");
    harness.close().await;
    junction_rejected
}

#[tokio::test]
async fn a_slide_rename_retry_stops_when_staging_becomes_a_junction() {
    const MAX_ATTEMPTS: usize = 3;

    let mut junction_rejected = false;
    for attempt in 1..=MAX_ATTEMPTS {
        if run_slide_rename_retry_scenario().await {
            junction_rejected = true;
            break;
        }
        eprintln!(
            "두 이름 바꾸기 사이의 폴더 없음 창에 걸린 시도 {attempt}/{MAX_ATTEMPTS}: 새 작업으로 다시 만든다"
        );
    }
    assert!(
        junction_rejected,
        "연결 폴더가 놓인 뒤의 재시도가 staging 경로로 거부된 결과를 {MAX_ATTEMPTS}번 안에 한 번도 관찰하지 못했다"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_waits_for_an_in_progress_folder_move() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_505u64;
    let paths = publish_slides(&harness, article_id, &[VALID_WEBP, VALID_WEBP]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;
    let final_folder = stored_paths(&harness.database_path(), &submitted.id)
        .1
        .expect("recorded final folder");
    // 이동 재시도가 공유 위반으로 막혀 있는 동안 shutdown을 시작한다.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!final_folder.exists());

    tokio::time::timeout(Duration::from_secs(15), harness.engine().shutdown())
        .await
        .expect("shutdown은 진행 중인 파일 이동이 멈출 때까지 기다려야 한다");

    // shutdown이 반환된 뒤에야 이동을 막던 핸들을 놓는다. 그 뒤에도 파일이
    // 바뀌지 않아야 늦게 남은 파일 작업이 없다고 할 수 있다.
    drop(handle);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !final_folder.exists(),
        "shutdown이 반환된 뒤에는 최종 폴더가 생기면 안 된다"
    );
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "실패한 작업의 staging은 남아야 한다"
    );
    assert_eq!(
        std::fs::read(staging.join("001.webp")).expect("read staged Slide 1"),
        VALID_WEBP
    );
    harness.close().await;
}

#[tokio::test]
async fn a_download_root_that_is_a_junction_is_allowed() {
    let mut harness = DurableHarness::start().await;
    let target = harness
        .default_download_root
        .with_file_name("root-junction-target");
    std::fs::create_dir_all(&target).expect("create root junction target");
    create_directory_junction(&harness.default_download_root, &target);
    harness.open().await;

    let article_id = 9_600_506u64;
    publish_slides(&harness, article_id, &[VALID_WEBP]);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;

    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition("완료 기록 뒤 빈 staging 부모 정리", || {
        !target.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&target), vec![article_id.to_string()]);
    assert_eq!(
        list_dir_sorted(&target.join(article_id.to_string())),
        vec!["001.webp", "ComicInfo.xml", "info.json"]
    );
    assert!(
        std::fs::symlink_metadata(&harness.default_download_root)
            .expect("inspect root junction")
            .file_type()
            .is_symlink(),
        "사용자가 고른 download root 자체인 junction은 유지한다"
    );

    std::fs::remove_dir(&harness.default_download_root)
        .expect("remove root junction before cleanup");
    harness.close().await;
}
