//! 이슈 #9 구현 계약: Windows-safe 출력 이름 템플릿과 미리보기.
//!
//! 이름 계산 자체의 표는 `naming` 모듈 단위 시험이 맡고, 여기서는 공개
//! `DownloaderEngine` 인터페이스로 저장·미리보기·충돌·복구를 확인한다.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hentaipaw_engine::{DownloaderEngine, ErrorCode, JobStatus, Settings};
use rusqlite::Connection;
use serde_json::json;

use crate::support::{
    list_dir_sorted, open_handle_blocking_rename, request_count, slide_facts, staging_folder,
    stored_paths, submit_one_article, wait_for_condition, wait_for_job, wait_for_terminal,
    DurableHarness, TestArticle, TestResponse, TestSite, VALID_WEBP,
};

const DEFAULT_OUTPUT_TEMPLATE: &str = "[{artist}] {title} ({id})";

fn publish_slides(site: &TestSite, article: &mut TestArticle, slide_count: u32) -> Vec<String> {
    let mut paths = Vec::new();
    for number in 1..=slide_count {
        let path = format!("/cdn/{}/{number}.webp", article.id);
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(article);
    paths
}

fn article_url(site: &TestSite, article_id: u64) -> String {
    site.url(&format!("/articles/{article_id}"))
}

fn temp_root(harness: &DurableHarness) -> PathBuf {
    harness
        .data_root
        .parent()
        .expect("data root lives under the test temp root")
        .to_path_buf()
}

fn settings_for(download_root: &Path, output_template: &str) -> Settings {
    Settings {
        download_root: download_root.to_path_buf(),
        metadata_sidecars: true,
        output_template: output_template.to_string(),
        output_mode: Default::default(),
        max_concurrent_jobs: 2,
        max_concurrent_slides_per_job: 4,
        max_concurrent_requests: 8,
        listing_batch_pages: 10,
        proxy: Default::default(),
    }
}

fn units(path: &Path) -> usize {
    path.to_string_lossy().encode_utf16().count()
}

fn json_tags(tags: &[(u32, String)]) -> serde_json::Value {
    tags.iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect::<Vec<_>>()
        .into()
}

fn metadata_json(article: &TestArticle, site: &TestSite) -> String {
    json!({
        "articleId": article.id,
        "title": article.title,
        "artists": json_tags(&article.artists),
        "groups": json_tags(&article.groups),
        "parodies": json_tags(&article.parodies),
        "characters": json_tags(&article.characters),
        "tags": json_tags(&article.tags),
        "language": {"kind": "missing"},
        "category": article.category.as_ref().map(|(id, name)| json!({"id": id, "name": name})),
        "coverUrl": site.url(&format!("/covers/{}.webp", article.id)),
    })
    .to_string()
}

fn example_test_article() -> TestArticle {
    let mut article = TestArticle::new(984_195);
    article.title = "별빛 아래의 약속".to_string();
    article.artists = vec![
        (1, "아오이".to_string()),
        (2, "사쿠라".to_string()),
        (3, "미나토".to_string()),
    ];
    article.groups = vec![(4, "별빛 동인지".to_string())];
    article.parodies = vec![(5, "원작 패러디".to_string())];
    article.characters = vec![
        (6, "주인공".to_string()),
        (7, "친구".to_string()),
        (8, "선배".to_string()),
    ];
    article.tags = vec![(9, "로맨스".to_string())];
    article.language = Some("한국어".to_string());
    article.category = Some((10, "Hentai CG".to_string()));
    article
}

/// 미리보기는 예시 작품과 같은 메타데이터를 실제로 저장했을 때의 경로와 같다.
#[tokio::test]
async fn preview_matches_the_actual_saved_path_for_the_example_article() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    assert_eq!(
        harness.engine().settings().output_template,
        DEFAULT_OUTPUT_TEMPLATE
    );

    let mut article = example_test_article();
    publish_slides(&harness.site, &mut article, 2);

    let settings = harness.engine().settings();
    let preview = DownloaderEngine::preview_output_path(&settings)
        .expect("the default example preview resolves");
    assert!(preview.is_absolute());
    assert!(
        !harness.default_download_root.exists(),
        "preview must not read or create the download root"
    );

    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article.id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder.as_deref(), Some(preview.as_path()));
    assert_eq!(
        list_dir_sorted(&preview),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );

    // 여덟 토큰을 모두 쓰는 사용자 템플릿에서도 실제 저장과 미리보기가 같다.
    let all_tokens = "{artist}/{group}/{parody}/{character}/{language}/{category}/{title} ({id})";
    harness
        .engine()
        .update_settings(settings_for(&harness.default_download_root, all_tokens))
        .await
        .expect("save the all-token template");
    let preview_all = DownloaderEngine::preview_output_path(&harness.engine().settings())
        .expect("the all-token preview resolves");
    let forced_all = harness
        .engine()
        .force_redownload(&[article.id])
        .await
        .expect("force redownload for the second template");
    assert_eq!(forced_all.added.len(), 1);
    let completed_all = wait_for_terminal(harness.engine(), &forced_all.added[0].job_id).await;
    assert_eq!(
        completed_all.status,
        JobStatus::Completed,
        "{:?}",
        completed_all.error
    );
    assert_eq!(
        completed_all.output_folder.as_deref(),
        Some(preview_all.as_path())
    );
    assert_eq!(
        list_dir_sorted(&preview_all),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    harness.close().await;
}

/// 긴 한글 제목을 넣어도 실제로 저장된 최종 경로와 staging `.part`가 UTF-16
/// 240 예산 안에 있고 `({id})`가 남는다.
#[tokio::test]
async fn a_long_korean_title_saves_within_the_utf16_budget() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let article_id = 9_640_101u64;
    let mut article = TestArticle::new(article_id);
    article.title = "한".repeat(300);
    publish_slides(&harness.site, &mut article, 1);

    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let folder = completed.output_folder.expect("completed output folder");

    let leaf = folder.file_name().unwrap().to_string_lossy().into_owned();
    let suffix = format!(" ({article_id})");
    let title_part = leaf
        .strip_prefix("[sample artist] ")
        .and_then(|rest| rest.strip_suffix(&suffix))
        .expect("literals and ({id}) must remain");
    assert!(!title_part.is_empty());
    assert!(title_part.encode_utf16().count() < 300);

    // 이 PC는 LongPathsEnabled=1이라 저장 성공만으로는 부족하다. 실제 경로를
    // UTF-16 코드 단위로 직접 세어 240 예산을 확인한다.
    for entry in std::fs::read_dir(&folder).expect("read final folder") {
        let path = entry.expect("directory entry").path();
        assert!(units(&path) <= 240, "{} is too long", path.display());
    }
    let archive_part = PathBuf::from(format!("{}.cbz.part", folder.display()));
    assert!(units(&archive_part) <= 240, "{}", archive_part.display());
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let staging_part = staging.join("001.webp.part");
    assert!(units(&staging_part) <= 240, "{}", staging_part.display());
    harness.close().await;
}

/// 저장 검증과 미리보기는 같은 오류 코드를 돌려주고, 템플릿과 길이 검사가
/// 통과하기 전에는 저장 폴더를 만들지 않는다. 미리보기는 디스크를 읽지 않는다.
#[tokio::test]
async fn settings_save_and_preview_share_template_length_errors_without_touching_disk() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let previous = harness.engine().settings();
    let base = temp_root(&harness);

    let relative = PathBuf::from(r"relative\not-created");
    let unknown_root = base.join("unknown-root-not-created");
    let invalid_root = base.join("invalid-root-not-created");
    let long_root = base.join("r".repeat(40));
    let literal = "x".repeat(220);
    let cases = [
        (
            settings_for(&unknown_root, "{unknown}"),
            ErrorCode::OutputTemplateUnknownToken,
            unknown_root.clone(),
        ),
        (
            settings_for(&invalid_root, "a//b"),
            ErrorCode::OutputTemplateInvalidPath,
            invalid_root.clone(),
        ),
        (
            settings_for(&relative, "{unknown}"),
            ErrorCode::OutputTemplateUnknownToken,
            base.join("nothing-created-relative"),
        ),
        (
            settings_for(&relative, "{id}"),
            ErrorCode::DownloadRootNotAbsolute,
            base.join("nothing-created-relative"),
        ),
        (
            settings_for(&PathBuf::new(), "{id}"),
            ErrorCode::DownloadRootNotAbsolute,
            base.join("nothing-created-empty"),
        ),
        (
            settings_for(&long_root, &literal),
            ErrorCode::OutputPathTooLong,
            long_root.clone(),
        ),
    ];
    for (settings, expected_code, absent_root) in cases {
        let preview_error = DownloaderEngine::preview_output_path(&settings)
            .expect_err("preview must reject this input");
        assert_eq!(
            preview_error.code, expected_code,
            "preview {:?}: {preview_error:?}",
            settings.output_template
        );
        let save_error = harness
            .engine()
            .update_settings(settings.clone())
            .await
            .expect_err("settings save must reject this input");
        assert_eq!(
            save_error.code, expected_code,
            "save {:?}: {save_error:?}",
            settings.output_template
        );
        assert!(
            !absent_root.exists(),
            "rejected settings must not create {absent_root:?}"
        );
        assert_eq!(
            harness.engine().settings(),
            previous,
            "rejected settings must leave the active settings untouched"
        );
    }
    assert!(!long_root.exists(), "too-long root must not be created");

    // 미리보기는 절대 경로이면 존재 여부나 파일 여부를 읽지 않는다.
    let blockers = base.join("a-file-not-a-folder");
    std::fs::write(&blockers, b"not a directory").expect("write blocking file");
    let preview = DownloaderEngine::preview_output_path(&settings_for(&blockers, "{id}"))
        .expect("preview does not inspect the download root");
    assert_eq!(preview.parent(), Some(blockers.as_path()));
    harness.close().await;
}

/// 템플릿은 작업을 추가할 때 캡처되고, 이후 설정을 바꾸거나 재시작해도 그
/// 작업의 최종 경로를 바꾸지 않는다.
#[tokio::test]
async fn a_jobs_output_template_is_captured_and_survives_restart() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let first_template = "by-artist/{artist}/{title} ({id})";
    harness
        .engine()
        .update_settings(settings_for(&root, first_template))
        .await
        .expect("save the first template");

    let first_id = 9_640_001u64;
    let mut first_article = TestArticle::new(first_id);
    first_article.title = "Captured Before Restart".to_string();
    first_article.artists = vec![(1, "First Artist".to_string())];
    let first_paths = publish_slides(&harness.site, &mut first_article, 2);
    let first_gate = harness.site.hold_response(&first_paths[1]);
    let first = submit_one_article(harness.engine(), &article_url(&harness.site, first_id)).await;
    wait_for_job(harness.engine(), &first.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    wait_for_condition("first Slide 2 request arrives before close", || {
        request_count(&harness.site, &first_paths[1]) >= 1
    })
    .await;
    harness.close().await;
    first_gate.release();

    // 재시작 뒤 같은 작업을 다시 붙잡아 두고 설정을 바꾼다. 이미 캡처된
    // 템플릿은 첫 세션의 것이어야 한다.
    let second_gate = harness.site.hold_response(&first_paths[1]);
    harness.open().await;
    hang_until_recovered_request(&harness, &first.id, &first_paths[1]).await;
    harness
        .engine()
        .update_settings(settings_for(&root, "{id}"))
        .await
        .expect("change the template while the old job is active");
    second_gate.release();
    let completed_first = wait_for_terminal(harness.engine(), &first.id).await;
    assert_eq!(
        completed_first.status,
        JobStatus::Completed,
        "{:?}",
        completed_first.error
    );
    let expected_first = root
        .join("by-artist")
        .join("First Artist")
        .join(format!("Captured Before Restart ({first_id})"));
    assert_eq!(
        completed_first.output_folder.as_deref(),
        Some(expected_first.as_path())
    );

    let second_id = 9_640_002u64;
    let mut second_article = TestArticle::new(second_id);
    second_article.title = "Uses New Template".to_string();
    publish_slides(&harness.site, &mut second_article, 1);
    let second = submit_one_article(harness.engine(), &article_url(&harness.site, second_id)).await;
    let completed_second = wait_for_terminal(harness.engine(), &second.id).await;
    assert_eq!(completed_second.status, JobStatus::Completed);
    assert_eq!(
        completed_second.output_folder,
        Some(root.join(second_id.to_string()))
    );

    harness.reopen().await;
    let third_id = 9_640_003u64;
    let mut third_article = TestArticle::new(third_id);
    publish_slides(&harness.site, &mut third_article, 1);
    let third = submit_one_article(harness.engine(), &article_url(&harness.site, third_id)).await;
    let completed_third = wait_for_terminal(harness.engine(), &third.id).await;
    assert_eq!(completed_third.status, JobStatus::Completed);
    assert_eq!(
        completed_third.output_folder,
        Some(root.join(third_id.to_string())),
        "the changed template is still active after restart"
    );
    harness.close().await;
}

async fn hang_until_recovered_request(harness: &DurableHarness, job_id: &str, path: &str) {
    wait_for_condition("recovered job's next Slide request", || {
        request_count(&harness.site, path) >= 2
    })
    .await;
    wait_for_job(harness.engine(), job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
}

/// 템플릿에 `{id}`가 없으면 충돌 시 ` ({id})`, 그 뒤에는 ` ({id}) (2)`를
/// 마지막 구간에만 붙이고, 기존 폴더는 건드리지 않는다.
#[tokio::test]
async fn a_template_without_id_adds_the_id_suffix_then_numbered_suffixes_on_the_last_segment() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    harness
        .engine()
        .update_settings(settings_for(&root, "{artist}/{title}"))
        .await
        .expect("save the no-id template");
    let parent = root.join("Artist One");

    // 1) 기본 이름이 이미 있으면 ` ({id})`를 붙인다.
    let first_id = 9_650_001u64;
    std::fs::create_dir_all(&parent).expect("create parent");
    std::fs::write(parent.join("Same Title"), b"existing file").expect("write base sentinel");
    let mut first_article = TestArticle::new(first_id);
    first_article.title = "Same Title".to_string();
    first_article.artists = vec![(1, "Artist One".to_string())];
    publish_slides(&harness.site, &mut first_article, 1);
    let first = submit_one_article(harness.engine(), &article_url(&harness.site, first_id)).await;
    let first_done = wait_for_terminal(harness.engine(), &first.id).await;
    assert_eq!(
        first_done.status,
        JobStatus::Completed,
        "{:?}",
        first_done.error
    );
    let first_expected = parent.join(format!("Same Title ({first_id})"));
    assert_eq!(
        first_done.output_folder.as_deref(),
        Some(first_expected.as_path())
    );
    assert_eq!(
        std::fs::read(parent.join("Same Title")).expect("read base sentinel"),
        b"existing file"
    );
    assert!(first_expected.join("001.webp").is_file());

    // 2) 기본 이름과 ` ({id})`가 모두 있으면 ` ({id}) (2)`를 붙인다.
    let second_id = 9_650_002u64;
    std::fs::create_dir(parent.join(format!("Same Title ({second_id})")))
        .expect("create id-suffixed folder");
    let second_expected = parent.join(format!("Same Title ({second_id}) (2)"));
    let mut second_article = TestArticle::new(second_id);
    second_article.title = "Same Title".to_string();
    second_article.artists = vec![(1, "Artist One".to_string())];
    publish_slides(&harness.site, &mut second_article, 1);
    let second = submit_one_article(harness.engine(), &article_url(&harness.site, second_id)).await;
    let second_done = wait_for_terminal(harness.engine(), &second.id).await;
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "{:?}",
        second_done.error
    );
    assert_eq!(
        second_done.output_folder.as_deref(),
        Some(second_expected.as_path())
    );
    assert!(second_expected.join("001.webp").is_file());
    assert_eq!(
        second_expected.parent(),
        Some(parent.as_path()),
        "suffix belongs to the last segment only"
    );
    let mut expected_names = vec![
        "Same Title".to_string(),
        format!("Same Title ({first_id})"),
        format!("Same Title ({second_id})"),
        format!("Same Title ({second_id}) (2)"),
    ];
    expected_names.sort();
    assert_eq!(list_dir_sorted(&parent), expected_names);
    harness.close().await;
}

/// 끝나지 않은 다른 작업이 최종 경로로 기록해 둔 이름은 대소문자를 무시하고
/// 사용 중으로 보므로, 나중 작업이 같은 경로를 고르지 않는다.
#[tokio::test]
async fn an_active_jobs_recorded_final_path_reserves_that_name_case_insensitively() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    harness
        .engine()
        .update_settings(settings_for(&root, "{title}"))
        .await
        .expect("save the title-only template");

    let first_id = 9_650_101u64;
    let mut first_article = TestArticle::new(first_id);
    first_article.title = "Case Collision".to_string();
    let first_paths = publish_slides(&harness.site, &mut first_article, 2);
    let first_gate = harness.site.hold_response(&first_paths[1]);
    let first = submit_one_article(harness.engine(), &article_url(&harness.site, first_id)).await;
    wait_for_job(harness.engine(), &first.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let first_staging = staging_folder(&harness.database_path(), &first.id);
    let handle = open_handle_blocking_rename(&first_staging.join("001.webp"));
    first_gate.release();
    wait_for_condition("first job records its final path", || {
        stored_paths(&harness.database_path(), &first.id)
            .1
            .is_some()
    })
    .await;
    let recorded_first = stored_paths(&harness.database_path(), &first.id)
        .1
        .expect("recorded final path");
    assert_eq!(recorded_first, root.join("Case Collision"));
    assert!(
        !recorded_first.exists(),
        "the recorded path is still being moved, not published"
    );

    // 제목만 대소문자가 다른 두 번째 작업은 첫 작업의 기록과 겹치므로 피한다.
    let second_id = 9_650_102u64;
    let mut second_article = TestArticle::new(second_id);
    second_article.title = "case collision".to_string();
    publish_slides(&harness.site, &mut second_article, 1);
    let second = submit_one_article(harness.engine(), &article_url(&harness.site, second_id)).await;
    let second_done = wait_for_terminal(harness.engine(), &second.id).await;
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "{:?}",
        second_done.error
    );
    let expected_second = root.join(format!("case collision ({second_id})"));
    assert_eq!(
        second_done.output_folder.as_deref(),
        Some(expected_second.as_path()),
        "a case-insensitively reserved recorded path must be treated as used"
    );

    drop(handle);
    let first_done = wait_for_terminal(harness.engine(), &first.id).await;
    assert_eq!(
        first_done.status,
        JobStatus::Completed,
        "{:?}",
        first_done.error
    );
    assert_eq!(
        first_done.output_folder.as_deref(),
        Some(recorded_first.as_path())
    );
    assert!(recorded_first.join("001.webp").is_file());
    assert!(expected_second.join("001.webp").is_file());
    wait_for_condition("both jobs clean up the empty staging parent", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        vec![
            "Case Collision".to_string(),
            format!("case collision ({second_id})"),
        ]
    );
    harness.close().await;
}

/// 두 작업이 같은 이름 후보를 동시에 고르면 최종 경로 기록에서 한 작업만
/// 예약하고, 다른 작업은 다음 후보를 골라 서로 다른 폴더로 저장한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_jobs_that_choose_the_same_name_record_and_save_different_paths() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    harness
        .engine()
        .update_settings(settings_for(&root, "{title}"))
        .await
        .expect("save the title-only template");

    // 6,000자면 제목을 줄이는 계산이 두 번 겹칠 때 이동 재시도 3초를 넘기고,
    // 3,000자(750회)는 부하가 있어도 그 안에 끝난다. 더 짧으면 잠금을 걸기 전에
    // 이름이 정해진다.
    let title = "긴 제목".repeat(750);
    let first_id = 9_650_301u64;
    let mut first_article = TestArticle::new(first_id);
    first_article.title = title.clone();
    let mut second_article = TestArticle::new(9_650_302u64);
    second_article.title = title;
    let first_paths = publish_slides(&harness.site, &mut first_article, 1);
    let second_paths = publish_slides(&harness.site, &mut second_article, 1);
    let first_gate = harness.site.hold_response(&first_paths[0]);
    let second_gate = harness.site.hold_response(&second_paths[0]);

    let first = submit_one_article(
        harness.engine(),
        &article_url(&harness.site, first_article.id),
    )
    .await;
    let second = submit_one_article(
        harness.engine(),
        &article_url(&harness.site, second_article.id),
    )
    .await;
    wait_for_job(harness.engine(), &first.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    wait_for_job(harness.engine(), &second.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;

    let database = harness.database_path();
    let first_staging = staging_folder(&database, &first.id);
    let second_staging = staging_folder(&database, &second.id);
    first_gate.release();
    second_gate.release();
    wait_for_condition("both single Slides are verified", || {
        let first_facts = slide_facts(&database, &first.id);
        let second_facts = slide_facts(&database, &second.id);
        first_facts.len() == 1
            && first_facts[0].byte_count.is_some()
            && second_facts.len() == 1
            && second_facts[0].byte_count.is_some()
    })
    .await;

    // 두 작업은 예약을 읽은 뒤 긴 제목을 줄이는 동안 같은 기본 후보를 고른다.
    // writer lock으로 두 기록을 붙잡아 두고, staging 파일 공유 잠금으로 공개
    // 이동을 막아 어느 작업도 먼저 폴더를 차지하지 못하게 한다.
    let blocker = Connection::open(&database).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock before the final path claims");
    let first_handle = open_handle_blocking_rename(&first_staging.join("001.webp"));
    let second_handle = open_handle_blocking_rename(&second_staging.join("001.webp"));
    tokio::time::sleep(Duration::from_secs(2)).await;
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);

    wait_for_condition("both jobs record different final paths", || {
        let first_path = stored_paths(&database, &first.id).1;
        let second_path = stored_paths(&database, &second.id).1;
        matches!(
            (&first_path, &second_path),
            (Some(first), Some(second)) if first != second
        )
    })
    .await;
    let first_recorded = stored_paths(&database, &first.id)
        .1
        .expect("first recorded final path");
    let second_recorded = stored_paths(&database, &second.id)
        .1
        .expect("second recorded final path");
    assert_ne!(first_recorded, second_recorded);
    assert_eq!(first_recorded.parent(), Some(root.as_path()));
    assert_eq!(second_recorded.parent(), Some(root.as_path()));

    drop(first_handle);
    drop(second_handle);
    let first_done = wait_for_terminal(harness.engine(), &first.id).await;
    let second_done = wait_for_terminal(harness.engine(), &second.id).await;
    for (done, recorded) in [
        (&first_done, &first_recorded),
        (&second_done, &second_recorded),
    ] {
        assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
        assert_eq!(done.output_folder.as_deref(), Some(recorded.as_path()));
        assert!(recorded.join("001.webp").is_file());
    }
    harness.close().await;
}

/// 필요한 하위 폴더를 만들지 못하면 `io_error`(`path` 포함)로 끝나고, 검증한
/// Slide는 staging에 그대로 남는다. 이 시험의 후보 조회(`blocked/{id}`)는
/// Windows에서 `NotFound`(raw OS error 3)를 돌려줬고 `ERROR_DIRECTORY`(267)는
/// 나지 않았다.
#[tokio::test]
async fn a_failed_subfolder_creation_fails_with_io_error_and_keeps_verified_slides_in_staging() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    harness
        .engine()
        .update_settings(settings_for(&root, "blocked/{id}"))
        .await
        .expect("save a template with a subfolder");
    let blocker = root.join("blocked");
    std::fs::write(&blocker, b"a file where a folder is needed").expect("write blocker file");

    let article_id = 9_650_201u64;
    let mut article = TestArticle::new(article_id);
    publish_slides(&harness.site, &mut article, 2);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(blocker.to_string_lossy().as_ref()),
        "the failed parent folder path must be carried by the error"
    );
    assert!(error.message.contains("parent folder"), "{}", error.message);
    assert!(failed.output_folder.is_none());
    assert_eq!(
        std::fs::read(&blocker).expect("read blocker file"),
        b"a file where a folder is needed"
    );

    let staging = staging_folder(&harness.database_path(), &submitted.id);
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "verified Slides and sidecars stay in staging after the move cannot start"
    );
    for name in ["001.webp", "002.webp"] {
        assert_eq!(
            std::fs::read(staging.join(name)).expect("read staged Slide"),
            VALID_WEBP
        );
    }
    assert!(!root.join("blocked").join(article_id.to_string()).exists());
    harness.close().await;
}

const SCHEMA_V3: &str = r#"
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'completed', 'failed')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL
);
CREATE INDEX jobs_article_id ON jobs (article_id);
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    download_root TEXT NOT NULL
);
CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT NOT NULL,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
ALTER TABLE jobs ADD COLUMN staging_folder TEXT;
ALTER TABLE jobs ADD COLUMN final_folder TEXT;
CREATE TABLE job_slides (
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    slide_index INTEGER NOT NULL CHECK (slide_index >= 1),
    url TEXT NOT NULL,
    filename TEXT NOT NULL,
    byte_count INTEGER CHECK (byte_count IS NULL OR byte_count >= 0),
    crc32 INTEGER CHECK (crc32 IS NULL OR (crc32 >= 0 AND crc32 <= 4294967295)),
    PRIMARY KEY (job_id, slide_index)
);
ALTER TABLE jobs ADD COLUMN metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1));
ALTER TABLE settings ADD COLUMN metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1));
PRAGMA user_version = 3;
"#;

const SCHEMA3_RECORDED_ID: u64 = 9_630_001;
const SCHEMA3_QUEUED_ID: u64 = 9_630_002;
const SCHEMA3_NEW_ID: u64 = 9_630_003;

fn create_schema_three_database(harness: &DurableHarness, root: &Path) {
    let site = &harness.site;
    let recorded_id = SCHEMA3_RECORDED_ID;
    let mut recorded_article = TestArticle::new(recorded_id);
    let recorded_paths = publish_slides(site, &mut recorded_article, 2);
    let staging = root.join(".hentaipaw-staging").join("job-1-schema3");
    std::fs::create_dir_all(&staging).expect("create recorded staging folder");
    for number in 1..=2u32 {
        std::fs::write(staging.join(format!("{number:03}.webp")), VALID_WEBP)
            .expect("write verified Slide");
    }
    let mut queued_article = TestArticle::new(SCHEMA3_QUEUED_ID);
    publish_slides(site, &mut queued_article, 2);
    let mut new_article = TestArticle::new(SCHEMA3_NEW_ID);
    publish_slides(site, &mut new_article, 2);

    std::fs::create_dir_all(root).expect("create download root");
    std::fs::create_dir_all(&harness.data_root).expect("create data root");
    let connection = Connection::open(harness.database_path()).expect("open schema 3 database");
    connection
        .execute_batch(SCHEMA_V3)
        .expect("create schema version 3");
    connection
        .execute(
            "INSERT INTO settings (id, download_root, metadata_sidecars) VALUES (1, ?1, 1)",
            [root.to_string_lossy().into_owned()],
        )
        .expect("insert schema 3 settings");
    connection
        .execute(
            "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                progress_total, metadata_json, output_folder, error_json,
                                download_root, staging_folder, final_folder, metadata_sidecars)
             VALUES ('job-1', ?1, ?2, 'downloading', 2, 2, ?3, NULL, NULL, ?4, ?5, ?6, 1)",
            rusqlite::params![
                recorded_id as i64,
                article_url(site, recorded_id),
                metadata_json(&recorded_article, site),
                root.to_string_lossy().into_owned(),
                staging.to_string_lossy().into_owned(),
                root.join(recorded_id.to_string())
                    .to_string_lossy()
                    .into_owned(),
            ],
        )
        .expect("insert schema 3 job with recorded final path");
    for (index, path) in recorded_paths.iter().enumerate() {
        connection
            .execute(
                "INSERT INTO job_slides (job_id, slide_index, url, filename, byte_count, crc32)
                 VALUES ('job-1', ?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    index as i64 + 1,
                    site.url(path),
                    format!("{:03}.webp", index + 1),
                    VALID_WEBP.len() as i64,
                    i64::from(crc32fast::hash(VALID_WEBP)),
                ],
            )
            .expect("insert verified Slide row");
    }
    connection
        .execute(
            "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                progress_total, metadata_json, output_folder, error_json,
                                download_root, staging_folder, final_folder, metadata_sidecars)
             VALUES ('job-2', ?1, ?2, 'queued', 0, NULL, NULL, NULL, NULL, ?3, NULL, NULL, 1)",
            rusqlite::params![
                SCHEMA3_QUEUED_ID as i64,
                article_url(site, SCHEMA3_QUEUED_ID),
                root.to_string_lossy().into_owned(),
            ],
        )
        .expect("insert schema 3 queued job");
}

fn long_download_root(harness: &DurableHarness) -> PathBuf {
    let extra = 138usize
        .saturating_sub(units(&harness.default_download_root))
        .max(100);
    let root = harness.default_download_root.join("r".repeat(extra));
    assert!(units(&root) >= 138, "{}", root.display());
    root
}

async fn check_schema_three_jobs(long_root: bool) {
    let mut harness = DurableHarness::start_pristine().await;
    let root = if long_root {
        long_download_root(&harness)
    } else {
        harness.default_download_root.clone()
    };
    create_schema_three_database(&harness, &root);
    let recorded_id = SCHEMA3_RECORDED_ID;
    let queued_id = SCHEMA3_QUEUED_ID;
    let new_id = SCHEMA3_NEW_ID;

    harness.open().await;
    let site = &harness.site;
    let recorded_done = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        recorded_done.status,
        JobStatus::Completed,
        "{:?}",
        recorded_done.error
    );
    let expected_recorded = root.join(recorded_id.to_string());
    assert_eq!(
        recorded_done.output_folder.as_deref(),
        Some(expected_recorded.as_path()),
        "a schema 3 recorded final path using the default {{id}} template must be accepted"
    );
    assert_eq!(
        expected_recorded
            .file_name()
            .unwrap()
            .to_string_lossy()
            .as_ref(),
        recorded_id.to_string()
    );
    assert_eq!(
        list_dir_sorted(&expected_recorded),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert_eq!(
        request_count(site, &format!("/articles/{recorded_id}")),
        0,
        "the recorded staging and Slide Sequence resume without network"
    );

    let queued_done = wait_for_terminal(harness.engine(), "job-2").await;
    assert_eq!(
        queued_done.status,
        JobStatus::Completed,
        "{:?}",
        queued_done.error
    );
    assert_eq!(
        queued_done.output_folder.as_deref(),
        Some(root.join(queued_id.to_string()).as_path()),
        "a schema 3 job without a sequence still uses {{id}}"
    );
    assert_eq!(
        queued_done
            .output_folder
            .as_ref()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .as_ref(),
        queued_id.to_string()
    );
    assert_eq!(
        harness.engine().settings().output_template,
        DEFAULT_OUTPUT_TEMPLATE,
        "migrated Settings take the new default template"
    );

    let new_submitted = submit_one_article(harness.engine(), &article_url(site, new_id)).await;
    let new_done = wait_for_terminal(harness.engine(), &new_submitted.id).await;
    assert_eq!(
        new_done.status,
        JobStatus::Completed,
        "{:?}",
        new_done.error
    );
    let expected_new = root.join(format!(
        "[sample artist] Sample Article {new_id} ({new_id})"
    ));
    assert_eq!(
        new_done.output_folder.as_deref(),
        Some(expected_new.as_path()),
        "jobs added after migration use the new default template"
    );

    let connection = Connection::open(harness.database_path()).expect("open migrated database");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version");
    assert_eq!(version, i64::from(hentaipaw_engine::CURRENT_SCHEMA_VERSION));
    let templates = connection
        .prepare("SELECT id, output_template FROM jobs ORDER BY seq")
        .expect("prepare template query")
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query templates")
        .map(|row| row.expect("template row"))
        .collect::<Vec<_>>();
    assert_eq!(
        templates,
        vec![
            ("job-1".to_string(), "{id}".to_string()),
            ("job-2".to_string(), "{id}".to_string()),
            (
                new_submitted.id.clone(),
                DEFAULT_OUTPUT_TEMPLATE.to_string()
            ),
        ]
    );
    harness.close().await;
}

/// 스키마 3에서 올라온 끝나지 않은 작업은 `{id}`를 이어받고, 기록된 최종
/// 경로도 그대로 받아들인다. 새 작업만 새 기본 템플릿을 쓴다. 긴 저장 폴더
/// (UTF-16 138단위 이상)가 설정에 저장돼 있던 경우도 저장·복구가 길이 때문에
/// 실패하지 않는다.
#[tokio::test]
async fn schema_three_jobs_keep_the_id_template_and_recorded_final_path_while_new_jobs_use_the_new_default(
) {
    check_schema_three_jobs(false).await;
    check_schema_three_jobs(true).await;
}

/// 저장된 최종 경로가 이 작업의 템플릿과 작품 정보로 나올 수 없는 다른
/// 작품의 이름이면 거부하고, 그 작업만 `storage_error`로 끝난다.
#[tokio::test]
async fn a_recorded_final_path_for_another_article_is_rejected_without_touching_its_folder() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let template = "named/{artist}/{title} ({id})";
    harness
        .engine()
        .update_settings(settings_for(&root, template))
        .await
        .expect("save the custom template");

    let article_id = 9_630_101u64;
    let mut article = TestArticle::new(article_id);
    article.title = "Owned Name".to_string();
    article.artists = vec![(1, "Owner Artist".to_string())];
    let paths = publish_slides(&harness.site, &mut article, 2);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(2)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    harness.close().await;
    gate.release();

    let other_folder = root
        .join("named")
        .join("Other Artist")
        .join("Other Title (99)");
    std::fs::create_dir_all(&other_folder).expect("create other Article folder");
    std::fs::write(other_folder.join("keep.txt"), b"other job's file").expect("write sentinel");
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute(
                "UPDATE jobs SET final_folder = ?1 WHERE id = ?2",
                rusqlite::params![other_folder.to_string_lossy().into_owned(), submitted.id,],
            )
            .expect("record another Article's final path");
    }
    let requests_before = harness.site.request_paths().len();
    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("corrupt stored record error");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("recorded final folder"),
        "{}",
        error.message
    );
    assert_eq!(harness.site.request_paths().len(), requests_before);
    assert_eq!(
        std::fs::read(other_folder.join("keep.txt")).expect("read digit folder sentinel"),
        b"other job's file"
    );
    assert_eq!(list_dir_sorted(&other_folder), vec!["keep.txt"]);
    assert_eq!(
        std::fs::read(staging.join("001.webp")).expect("read verified staged Slide"),
        VALID_WEBP,
        "the rejected record must leave verified Slides in staging"
    );
    harness.close().await;
}
