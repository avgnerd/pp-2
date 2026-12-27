//! 이슈 #10 구현 계약: Metadata Sidecar(`ComicInfo.xml`, `info.json`) 시험.

use std::path::{Path, PathBuf};

use hentaipaw_engine::{
    ClearanceOutcome, DownloadJob, ErrorCode, JobProgress, JobStatus, Settings,
};
use roxmltree::Document;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::support::{
    list_dir_sorted, request_count, slide_facts, staging_folder, stored_paths, submit_one_article,
    wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness, EngineHarness,
    TestArticle, TestResponse, TestSite, VALID_WEBP,
};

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

fn viewer_path(article_id: u64) -> String {
    format!("/viewer?articleId={article_id}&page=1")
}

fn tag_refs(base: u32, names: &[&str]) -> Vec<(u32, String)> {
    names
        .iter()
        .enumerate()
        .map(|(index, name)| (base + index as u32, (*name).to_string()))
        .collect()
}

fn parse_xml(folder: &Path) -> (String, Vec<(String, String)>) {
    let xml = std::fs::read_to_string(folder.join("ComicInfo.xml")).expect("read ComicInfo.xml");
    let document = Document::parse(&xml).expect("ComicInfo.xml must be well-formed XML");
    let root = document.root_element();
    assert_eq!(root.tag_name().name(), "ComicInfo");
    assert_eq!(
        root.tag_name().namespace(),
        None,
        "ComicInfo must not have a namespace"
    );
    let children = root
        .children()
        .filter(|node| node.is_element())
        .map(|node| {
            (
                node.tag_name().name().to_string(),
                node.text().unwrap_or_default().to_string(),
            )
        })
        .collect();
    (xml, children)
}

fn read_info_json(folder: &Path) -> (String, Value) {
    let text = std::fs::read_to_string(folder.join("info.json")).expect("read info.json");
    let value: Value = serde_json::from_str(&text).expect("info.json must be valid JSON");
    assert!(value.is_object(), "info.json must be a JSON object");
    (text, value)
}

fn xml_value<'a>(children: &'a [(String, String)], name: &str) -> Option<&'a str> {
    children
        .iter()
        .find(|(element, _)| element == name)
        .map(|(_, value)| value.as_str())
}

fn completed_folder(job: &DownloadJob) -> PathBuf {
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    job.output_folder
        .clone()
        .expect("a completed Download Job has an output folder")
}

#[tokio::test]
async fn completed_folder_contains_both_sidecars_with_contract_values() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    assert!(
        harness.engine.settings().metadata_sidecars,
        "Metadata Sidecars are on by default"
    );

    let article_id = 9_900_001u64;
    let mut article = TestArticle::new(article_id);
    article.title = "별빛 아래의 약속".to_string();
    article.artists = vec![(10, "아오이".to_string()), (11, "사쿠라".to_string())];
    article.groups = vec![(20, "동인지 그룹".to_string())];
    article.parodies = vec![(30, "원작 패러디".to_string())];
    article.characters = vec![(40, "주인공".to_string())];
    article.tags = vec![(50, "로맨스".to_string()), (51, "판타지".to_string())];
    article.language = Some("日本語".to_string());
    article.category = Some((60, "Hentai CG".to_string()));
    let slide_paths = publish_slides(&harness.site, &mut article, 2);

    let source_url = article_url(&harness.site, article_id);
    let submitted = submit_one_article(&harness.engine, &source_url).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    let folder = completed_folder(&completed);

    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    for name in ["001.webp", "002.webp"] {
        assert_eq!(
            std::fs::read(folder.join(name)).expect("read published Slide"),
            VALID_WEBP
        );
    }

    let (xml, children) = parse_xml(&folder);
    assert!(
        xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"),
        "ComicInfo.xml must start with the XML 1.0 UTF-8 declaration: {xml:?}"
    );
    let expected_xml = vec![
        ("Title", "별빛 아래의 약속"),
        ("Writer", "아오이, 사쿠라"),
        ("Publisher", "동인지 그룹"),
        ("Genre", "Hentai CG"),
        ("Tags", "로맨스, 판타지, parody:원작 패러디"),
        ("Web", source_url.as_str()),
        ("PageCount", "2"),
        ("LanguageISO", "ja"),
        ("Characters", "주인공"),
    ];
    let actual_xml: Vec<(&str, &str)> = children
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(actual_xml, expected_xml);

    let (json_text, info) = read_info_json(&folder);
    assert!(
        json_text.starts_with("{\n  "),
        "info.json must be an indented JSON object: {json_text:?}"
    );
    assert_eq!(
        info,
        json!({
            "articleId": article_id,
            "title": "별빛 아래의 약속",
            "artists": ["아오이", "사쿠라"],
            "groups": ["동인지 그룹"],
            "parodies": ["원작 패러디"],
            "characters": ["주인공"],
            "tags": ["로맨스", "판타지"],
            "language": {"name": "日本語", "code": "ja"},
            "category": "Hentai CG",
            "sourceUrl": source_url.as_str(),
            "slideCount": 2,
        })
    );

    let requests = harness.site.request_paths();
    assert_eq!(
        requests.len(),
        4,
        "sidecars use the stored metadata and make no extra site requests: {requests:?}"
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(request_count(&harness.site, &viewer_path(article_id)), 1);
    for path in &slide_paths {
        assert_eq!(request_count(&harness.site, path), 1);
    }
    harness.engine.shutdown().await;
}

struct TextCase {
    label: &'static str,
    article_id: u64,
    title: &'static str,
    artists: &'static [&'static str],
    groups: &'static [&'static str],
    parodies: &'static [&'static str],
    characters: &'static [&'static str],
    tags: &'static [&'static str],
    category: &'static str,
    expected_title: &'static str,
    expected_writer: &'static str,
    expected_publisher: &'static str,
    expected_genre: &'static str,
    expected_tags: &'static str,
    expected_characters: &'static str,
    expected_json_title: &'static str,
    expected_json_artists: &'static [&'static str],
    expected_json_groups: &'static [&'static str],
    expected_json_parodies: &'static [&'static str],
    expected_json_characters: &'static [&'static str],
    expected_json_tags: &'static [&'static str],
    expected_json_category: &'static str,
}

#[tokio::test]
async fn xml_text_handles_special_characters_invalid_controls_and_commas() {
    let cases = [
        TextCase {
            label: "XML 특수 문자",
            article_id: 9_900_101,
            title: r#"Tom & Jerry <3 > "quotes" 'apos'"#,
            artists: &["A & B", "<Artist>"],
            groups: &["G > H & I"],
            parodies: &["P & Q <R>"],
            characters: &["C \"D\" 'E'"],
            tags: &["T < U", "V & W"],
            category: "G & <Genre>",
            expected_title: r#"Tom & Jerry <3 > "quotes" 'apos'"#,
            expected_writer: "A & B, <Artist>",
            expected_publisher: "G > H & I",
            expected_genre: "G & <Genre>",
            expected_tags: "T < U, V & W, parody:P & Q <R>",
            expected_characters: "C \"D\" 'E'",
            expected_json_title: r#"Tom & Jerry <3 > "quotes" 'apos'"#,
            expected_json_artists: &["A & B", "<Artist>"],
            expected_json_groups: &["G > H & I"],
            expected_json_parodies: &["P & Q <R>"],
            expected_json_characters: &["C \"D\" 'E'"],
            expected_json_tags: &["T < U", "V & W"],
            expected_json_category: "G & <Genre>",
        },
        TextCase {
            label: "XML 1.0에서 쓸 수 없는 제어 문자",
            article_id: 9_900_102,
            title: "A\u{0001}B\u{0008}C\u{000E}D\u{001F}E\u{FFFE}F\u{FFFF}G",
            artists: &["W\u{0001}X", "Y\u{001F}Z"],
            groups: &["G\u{0008}H"],
            parodies: &["P\u{FFFE}Q"],
            characters: &["C\u{000E}D"],
            tags: &["T\u{0001}U"],
            category: "K\u{001F}L",
            expected_title: "ABCDEFG",
            expected_writer: "WX, YZ",
            expected_publisher: "GH",
            expected_genre: "KL",
            expected_tags: "TU, parody:PQ",
            expected_characters: "CD",
            expected_json_title: "A\u{0001}B\u{0008}C\u{000E}D\u{001F}E\u{FFFE}F\u{FFFF}G",
            expected_json_artists: &["W\u{0001}X", "Y\u{001F}Z"],
            expected_json_groups: &["G\u{0008}H"],
            expected_json_parodies: &["P\u{FFFE}Q"],
            expected_json_characters: &["C\u{000E}D"],
            expected_json_tags: &["T\u{0001}U"],
            expected_json_category: "K\u{001F}L",
        },
        TextCase {
            label: "이름 안의 쉼표",
            article_id: 9_900_103,
            title: "Title, with comma",
            artists: &["Alpha, Beta", "Gamma"],
            groups: &["Group, One"],
            parodies: &["Parody, One"],
            characters: &["Hero, One"],
            tags: &["Tag, One", "Tag Two"],
            category: "Category, One",
            expected_title: "Title, with comma",
            expected_writer: "Alpha  Beta, Gamma",
            expected_publisher: "Group  One",
            expected_genre: "Category  One",
            expected_tags: "Tag  One, Tag Two, parody:Parody  One",
            expected_characters: "Hero  One",
            expected_json_title: "Title, with comma",
            expected_json_artists: &["Alpha, Beta", "Gamma"],
            expected_json_groups: &["Group, One"],
            expected_json_parodies: &["Parody, One"],
            expected_json_characters: &["Hero, One"],
            expected_json_tags: &["Tag, One", "Tag Two"],
            expected_json_category: "Category, One",
        },
    ];

    for case in cases {
        let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
        let mut article = TestArticle::new(case.article_id);
        article.title = case.title.to_string();
        article.artists = tag_refs(100, case.artists);
        article.groups = tag_refs(200, case.groups);
        article.parodies = tag_refs(300, case.parodies);
        article.characters = tag_refs(400, case.characters);
        article.tags = tag_refs(500, case.tags);
        article.category = Some((600, case.category.to_string()));
        article.language = Some("日本語".to_string());
        publish_slides(&harness.site, &mut article, 1);

        let source_url = article_url(&harness.site, case.article_id);
        let submitted = submit_one_article(&harness.engine, &source_url).await;
        let folder = completed_folder(&wait_for_terminal(&harness.engine, &submitted.id).await);

        let (_, children) = parse_xml(&folder);
        assert_eq!(
            xml_value(&children, "Title"),
            Some(case.expected_title),
            "{}: Title",
            case.label
        );
        assert_eq!(
            xml_value(&children, "Writer"),
            Some(case.expected_writer),
            "{}: Writer",
            case.label
        );
        assert_eq!(
            xml_value(&children, "Publisher"),
            Some(case.expected_publisher),
            "{}: Publisher",
            case.label
        );
        assert_eq!(
            xml_value(&children, "Genre"),
            Some(case.expected_genre),
            "{}: Genre",
            case.label
        );
        assert_eq!(
            xml_value(&children, "Tags"),
            Some(case.expected_tags),
            "{}: Tags",
            case.label
        );
        assert_eq!(
            xml_value(&children, "Characters"),
            Some(case.expected_characters),
            "{}: Characters",
            case.label
        );

        let (_, info) = read_info_json(&folder);
        assert_eq!(
            info,
            json!({
                "articleId": case.article_id,
                "title": case.expected_json_title,
                "artists": case.expected_json_artists,
                "groups": case.expected_json_groups,
                "parodies": case.expected_json_parodies,
                "characters": case.expected_json_characters,
                "tags": case.expected_json_tags,
                "language": {"name": "日本語", "code": "ja"},
                "category": case.expected_json_category,
                "sourceUrl": source_url.as_str(),
                "slideCount": 1,
            }),
            "{}: info.json",
            case.label
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn omits_absent_fields_empty_lists_and_unknown_language_codes() {
    let cases = [
        (9_900_201u64, Some("Klingon"), json!({"name": "Klingon"})),
        (9_900_202u64, None, Value::Null),
    ];
    for (article_id, language, expected_language) in cases {
        let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
        let mut article = TestArticle::new(article_id);
        article.title = "빈 필드 시험".to_string();
        article.artists.clear();
        article.groups.clear();
        article.parodies.clear();
        article.characters.clear();
        article.tags.clear();
        article.language = language.map(str::to_string);
        article.category = None;
        publish_slides(&harness.site, &mut article, 1);

        let source_url = article_url(&harness.site, article_id);
        let submitted = submit_one_article(&harness.engine, &source_url).await;
        let folder = completed_folder(&wait_for_terminal(&harness.engine, &submitted.id).await);

        let (_, children) = parse_xml(&folder);
        let names: Vec<&str> = children.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["Title", "Web", "PageCount"],
            "language: {language:?}"
        );
        assert_eq!(xml_value(&children, "Title"), Some("빈 필드 시험"));
        assert_eq!(xml_value(&children, "Web"), Some(source_url.as_str()));
        assert_eq!(xml_value(&children, "PageCount"), Some("1"));

        let (_, info) = read_info_json(&folder);
        let mut expected = json!({
            "articleId": article_id,
            "title": "빈 필드 시험",
            "sourceUrl": source_url.as_str(),
            "slideCount": 1,
        });
        if expected_language != Value::Null {
            expected["language"] = expected_language;
        }
        assert_eq!(info, expected, "language: {language:?}");
        for key in [
            "artists",
            "groups",
            "parodies",
            "characters",
            "tags",
            "category",
        ] {
            assert!(
                info.get(key).is_none(),
                "{key} must be omitted: {info} (language: {language:?})"
            );
        }
        if language.is_some() {
            assert!(
                info["language"].get("code").is_none(),
                "an unknown language has no code: {info}"
            );
        } else {
            assert!(
                info.get("language").is_none(),
                "a missing language is omitted: {info}"
            );
        }
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn metadata_sidecar_choice_is_captured_at_enqueue_and_survives_restart() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    assert!(harness.engine().settings().metadata_sidecars);
    let root = harness.default_download_root.clone();

    // A는 설정이 켜져 있을 때 추가하고 두 번째 Slide를 기다리는 중에 끈다.
    let article_a_id = 9_900_301u64;
    let mut article_a = TestArticle::new(article_a_id);
    article_a.title = "A: 설정을 끄기 전에 추가".to_string();
    let paths_a = publish_slides(&harness.site, &mut article_a, 2);
    let gate_a = harness.site.hold_response(&paths_a[1]);
    let submitted_a =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_a_id)).await;
    wait_for_job(harness.engine(), &submitted_a.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    wait_for_condition("A의 두 번째 Slide 요청", || {
        request_count(&harness.site, &paths_a[1]) >= 1
    })
    .await;
    let staging_a = staging_folder(&harness.database_path(), &submitted_a.id);
    assert!(staging_a.join("001.webp").is_file());
    assert!(
        !staging_a.join("ComicInfo.xml").exists(),
        "sidecars are written only after every Slide is verified"
    );
    harness.close().await;
    gate_a.release();

    // 재시작해 A를 이어받는 중에 설정을 끈다.
    let resume_gate_a = harness.site.hold_response(&paths_a[1]);
    harness.open().await;
    assert!(
        harness.engine().settings().metadata_sidecars,
        "the setting stays on after restart"
    );
    wait_for_job(harness.engine(), &submitted_a.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    wait_for_condition("재시작 뒤 A의 두 번째 Slide 요청", || {
        request_count(&harness.site, &paths_a[1]) >= 2
    })
    .await;
    let saved = harness
        .engine()
        .update_settings(Settings {
            download_root: root.clone(),
            metadata_sidecars: false,
        })
        .await
        .expect("turn Metadata Sidecars off");
    assert!(!saved.metadata_sidecars);
    assert!(!harness.engine().settings().metadata_sidecars);

    // B는 설정을 끈 뒤에 추가한다.
    let article_b_id = 9_900_302u64;
    let mut article_b = TestArticle::new(article_b_id);
    article_b.title = "B: 설정을 끈 뒤 추가".to_string();
    publish_slides(&harness.site, &mut article_b, 1);
    let submitted_b =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_b_id)).await;
    let folder_b = completed_folder(&wait_for_terminal(harness.engine(), &submitted_b.id).await);
    assert_eq!(
        list_dir_sorted(&folder_b),
        vec!["001.webp"],
        "a job added after turning the setting off has no sidecars"
    );

    // 설정을 끄기 전에 추가한 A는 이어받아 완료해도 사이드카를 쓴다.
    resume_gate_a.release();
    let folder_a = completed_folder(&wait_for_terminal(harness.engine(), &submitted_a.id).await);
    assert_eq!(
        list_dir_sorted(&folder_a),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "the job added while the setting was on keeps its sidecars"
    );

    // 꺼진 설정은 재시작 뒤에도 유지된다.
    harness.close().await;
    harness.open().await;
    assert!(
        !harness.engine().settings().metadata_sidecars,
        "the off setting survives restart"
    );
    assert!(folder_a.join("ComicInfo.xml").is_file());
    assert!(!folder_b.join("ComicInfo.xml").exists());

    // C는 설정이 꺼진 채 추가해 중단하고, 재시작해 이어받는 중에 설정을 켠다.
    let article_c_id = 9_900_303u64;
    let mut article_c = TestArticle::new(article_c_id);
    article_c.title = "C: 설정이 꺼진 채 이어받기".to_string();
    let paths_c = publish_slides(&harness.site, &mut article_c, 2);
    let gate_c = harness.site.hold_response(&paths_c[1]);
    let submitted_c =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_c_id)).await;
    wait_for_job(harness.engine(), &submitted_c.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    wait_for_condition("C의 두 번째 Slide 요청", || {
        request_count(&harness.site, &paths_c[1]) >= 1
    })
    .await;
    harness.close().await;
    gate_c.release();

    let resume_gate_c = harness.site.hold_response(&paths_c[1]);
    harness.open().await;
    assert!(
        !harness.engine().settings().metadata_sidecars,
        "the off setting still persists across the next restart"
    );
    wait_for_job(harness.engine(), &submitted_c.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    wait_for_condition("재시작 뒤 C의 두 번째 Slide 요청", || {
        request_count(&harness.site, &paths_c[1]) >= 2
    })
    .await;
    harness
        .engine()
        .update_settings(Settings {
            download_root: root.clone(),
            metadata_sidecars: true,
        })
        .await
        .expect("turn Metadata Sidecars back on");
    resume_gate_c.release();
    let folder_c = completed_folder(&wait_for_terminal(harness.engine(), &submitted_c.id).await);
    assert_eq!(
        list_dir_sorted(&folder_c),
        vec!["001.webp", "002.webp"],
        "the job added while off stays without sidecars after the setting is turned back on"
    );

    // D는 설정을 다시 켠 뒤에 추가한다.
    let article_d_id = 9_900_304u64;
    let mut article_d = TestArticle::new(article_d_id);
    article_d.title = "D: 다시 켠 뒤 추가".to_string();
    publish_slides(&harness.site, &mut article_d, 1);
    let submitted_d =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_d_id)).await;
    let folder_d = completed_folder(&wait_for_terminal(harness.engine(), &submitted_d.id).await);
    assert_eq!(
        list_dir_sorted(&folder_d),
        vec!["001.webp", "ComicInfo.xml", "info.json"]
    );

    harness.close().await;
    harness.open().await;
    assert!(
        harness.engine().settings().metadata_sidecars,
        "the on setting survives restart"
    );
    assert!(folder_a.join("ComicInfo.xml").is_file());
    assert!(!folder_b.join("ComicInfo.xml").exists());
    assert!(!folder_c.join("ComicInfo.xml").exists());
    assert!(folder_d.join("ComicInfo.xml").is_file());
    harness.close().await;
}

#[tokio::test]
async fn resumed_job_rewrites_both_sidecars_from_scratch() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_900_401u64;
    let mut article = TestArticle::new(article_id);
    article.title = "이어받은 작업의 사이드카".to_string();
    article.artists = vec![(1, "다시 쓰는 작가".to_string())];
    article.language = Some("한국어".to_string());
    let paths = publish_slides(&harness.site, &mut article, 2);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    wait_for_condition("두 번째 Slide 요청", || {
        request_count(&harness.site, &paths[1]) >= 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    harness.close().await;
    gate.release();

    // 쓰다 만 사이드카가 staging에 남아 있는 상태를 만든다. 최종 내용보다 길게 둔다.
    let stale_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ComicInfo><Title>STALE-{}</Title></ComicInfo>",
        "x".repeat(4096)
    );
    let stale_json = format!("{{\"stale\": \"{}\"}}", "y".repeat(4096));
    std::fs::write(staging.join("ComicInfo.xml"), stale_xml)
        .expect("leave a partial ComicInfo.xml");
    std::fs::write(staging.join("info.json"), stale_json).expect("leave a partial info.json");

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    let folder = completed_folder(&completed);
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    let (xml, children) = parse_xml(&folder);
    assert!(
        !xml.contains("STALE-"),
        "leftover XML from the interrupted attempt must not remain"
    );
    assert_eq!(
        xml_value(&children, "Title"),
        Some("이어받은 작업의 사이드카")
    );
    assert_eq!(xml_value(&children, "Writer"), Some("다시 쓰는 작가"));
    assert_eq!(xml_value(&children, "PageCount"), Some("2"));
    assert_eq!(xml_value(&children, "LanguageISO"), Some("ko"));

    let source_url = article_url(&harness.site, article_id);
    let (json_text, info) = read_info_json(&folder);
    assert!(
        !json_text.contains("stale"),
        "leftover JSON from the interrupted attempt must not remain"
    );
    assert_eq!(
        info,
        json!({
            "articleId": article_id,
            "title": "이어받은 작업의 사이드카",
            "artists": ["다시 쓰는 작가"],
            "tags": ["sample tag"],
            "language": {"name": "한국어", "code": "ko"},
            "category": "Hentai CG",
            "sourceUrl": source_url.as_str(),
            "slideCount": 2,
        })
    );

    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(request_count(&harness.site, &viewer_path(article_id)), 1);
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    harness.close().await;
}

#[tokio::test]
async fn sidecar_write_failure_ends_the_job_with_io_error_and_publishes_nothing() {
    for blocked in ["ComicInfo.xml", "info.json"] {
        let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
        let article_id = 9_900_501u64;
        let mut article = TestArticle::new(article_id);
        article.title = "쓰기 실패 시험".to_string();
        let paths = publish_slides(&harness.site, &mut article, 2);
        let gate = harness.site.hold_response(&paths[1]);
        let submitted =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        wait_for_job(&harness.engine, &submitted.id, |job| {
            job.status == JobStatus::Downloading
                && job.progress
                    == JobProgress {
                        completed: 1,
                        total: Some(2),
                    }
        })
        .await;
        wait_for_condition("두 번째 Slide 요청", || {
            request_count(&harness.site, &paths[1]) >= 1
        })
        .await;
        let staging = staging_folder(&harness.database_path(), &submitted.id);
        std::fs::create_dir(staging.join(blocked))
            .expect("block the sidecar path with a directory");
        gate.release();

        let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(failed.status, JobStatus::Failed, "blocked {blocked}");
        let error = failed
            .error
            .expect("a failed Download Job carries an error");
        assert_eq!(
            error.code,
            ErrorCode::IoError,
            "blocked {blocked}: {error:?}"
        );
        let expected_path = staging.join(blocked).to_string_lossy().into_owned();
        assert_eq!(
            error.path.as_deref(),
            Some(expected_path.as_str()),
            "blocked {blocked}"
        );
        assert_eq!(
            error.slide_index, None,
            "a sidecar failure is not a Slide failure"
        );
        assert!(failed.output_folder.is_none());
        let final_folder = harness.download_root().join(article_id.to_string());
        assert!(
            !final_folder.exists(),
            "blocked {blocked}: the final folder must not be created"
        );
        assert_eq!(
            stored_paths(&harness.database_path(), &submitted.id),
            (Some(staging.clone()), None),
            "blocked {blocked}: the final path is recorded only after sidecars are written"
        );
        for name in ["001.webp", "002.webp"] {
            assert_eq!(
                std::fs::read(staging.join(name)).expect("read verified Slide in staging"),
                VALID_WEBP,
                "blocked {blocked}: verified Slides stay in staging"
            );
        }
        let facts = slide_facts(&harness.database_path(), &submitted.id);
        assert!(
            facts
                .iter()
                .all(|slide| slide.byte_count.is_some() && slide.crc32.is_some()),
            "blocked {blocked}: every Slide stays verified"
        );
        harness.engine.shutdown().await;
    }
}

const SCHEMA_V2: &str = r#"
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
PRAGMA user_version = 2;
"#;

#[tokio::test]
async fn opening_a_schema_two_database_enables_sidecars_and_resumes_existing_jobs() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_900_601u64;
    let mut article = TestArticle::new(article_id);
    article.title = "스키마 2 이어받기".to_string();
    article.artists = vec![(1, "작가".to_string())];
    article.groups = vec![(2, "그룹".to_string())];
    article.parodies.clear();
    article.characters.clear();
    article.tags = vec![(3, "태그".to_string())];
    article.language = Some("한국어".to_string());
    article.category = Some((4, "Hentai CG".to_string()));
    let slide_paths = publish_slides(&harness.site, &mut article, 2);

    let source_url = article_url(&harness.site, article_id);
    let cover_url = harness.site.url(&format!("/covers/{article_id}.webp"));
    let staging = harness
        .default_download_root
        .join(".hentaipaw-staging")
        .join("job-1-schema2");
    std::fs::create_dir_all(&staging).expect("create the recorded staging folder");
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("write the verified Slide");
    let metadata_json = json!({
        "articleId": article_id,
        "title": article.title,
        "artists": [{"id": 1, "name": "작가"}],
        "groups": [{"id": 2, "name": "그룹"}],
        "parodies": [],
        "characters": [],
        "tags": [{"id": 3, "name": "태그"}],
        "language": {"kind": "mapped", "name": "한국어", "code": "ko"},
        "category": {"id": 4, "name": "Hentai CG"},
        "coverUrl": cover_url,
    })
    .to_string();

    {
        std::fs::create_dir_all(&harness.data_root).expect("create the data root for schema v2");
        let connection =
            Connection::open(harness.database_path()).expect("create schema v2 database");
        connection
            .execute_batch(SCHEMA_V2)
            .expect("create schema version 2");
        connection
            .execute(
                "INSERT INTO settings (id, download_root) VALUES (1, ?1)",
                rusqlite::params![harness.default_download_root.to_string_lossy().into_owned()],
            )
            .expect("insert schema v2 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, error_json,
                                    download_root, staging_folder, final_folder)
                 VALUES ('job-1', ?1, ?2, 'downloading', 1, 2, ?3, NULL, NULL, ?4, ?5, NULL)",
                rusqlite::params![
                    article_id as i64,
                    source_url,
                    metadata_json,
                    harness.default_download_root.to_string_lossy().into_owned(),
                    staging.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema v2 unfinished job");
        connection
            .execute(
                "INSERT INTO job_slides (job_id, slide_index, url, filename, byte_count, crc32)
                 VALUES ('job-1', 1, ?1, '001.webp', ?2, ?3)",
                rusqlite::params![
                    article.slide_urls[0],
                    VALID_WEBP.len() as i64,
                    i64::from(crc32fast::hash(VALID_WEBP)),
                ],
            )
            .expect("insert verified Slide 1");
        connection
            .execute(
                "INSERT INTO job_slides (job_id, slide_index, url, filename)
                 VALUES ('job-1', 2, ?1, '002.webp')",
                rusqlite::params![article.slide_urls[1]],
            )
            .expect("insert unverified Slide 2");
    }

    harness.open().await;
    assert!(
        harness.engine().settings().metadata_sidecars,
        "a schema 2 settings row is migrated as enabled"
    );
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    let folder = completed_folder(&completed);
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );

    let (_, children) = parse_xml(&folder);
    assert_eq!(xml_value(&children, "Title"), Some("스키마 2 이어받기"));
    assert_eq!(xml_value(&children, "Writer"), Some("작가"));
    assert_eq!(xml_value(&children, "Publisher"), Some("그룹"));
    assert_eq!(xml_value(&children, "Genre"), Some("Hentai CG"));
    assert_eq!(xml_value(&children, "Tags"), Some("태그"));
    assert_eq!(xml_value(&children, "Web"), Some(source_url.as_str()));
    assert_eq!(xml_value(&children, "PageCount"), Some("2"));
    assert_eq!(xml_value(&children, "LanguageISO"), Some("ko"));
    assert_eq!(xml_value(&children, "Characters"), None);

    let (_, info) = read_info_json(&folder);
    assert_eq!(
        info,
        json!({
            "articleId": article_id,
            "title": "스키마 2 이어받기",
            "artists": ["작가"],
            "groups": ["그룹"],
            "tags": ["태그"],
            "language": {"name": "한국어", "code": "ko"},
            "category": "Hentai CG",
            "sourceUrl": source_url.as_str(),
            "slideCount": 2,
        })
    );

    assert_eq!(
        harness.site.request_paths(),
        vec![slide_paths[1].clone()],
        "the stored metadata and the verified Slide 1 are reused without new site requests"
    );
    harness.close().await;
    {
        let connection = Connection::open(harness.database_path()).expect("open migrated database");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read schema version");
        assert_eq!(version, 3, "schema version must be upgraded to 3");
    }
}
