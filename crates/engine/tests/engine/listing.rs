//! **Listing** 읽기와 선택 추가(#16), 쪽 지정 읽기(#17)의 엔진 통합 시험.
//!
//! 구현 계약 1~6, 10~15의 엔진 확인 항목을 로컬 시험 서버와 실제 SQLite로
//! 검증한다. 실제 사이트에는 요청하지 않는다.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hentaipaw_engine::{
    CoverFormat, DownloadJob, DuplicateArticle, DuplicateReason, ErrorCode, JobStatus, Language,
    ListingCandidate, ListingKind, ListingPage, ListingSelection, OutputMode, QueueHold, Settings,
    Url,
};
use scraper::{Html, Selector};

use crate::holds::GateHarness;
use crate::support::{
    article_url, escape_html, install_verified_session, request_count, submit_one_article,
    wait_for_condition, wait_for_hold, wait_for_job, wait_for_terminal, EngineHarness, TestArticle,
    TestResponse, TestSite, STALL_TIMEOUT, VALID_PNG, VALID_WEBP,
};

const ARTIST_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-artist.html");
const RANK_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-rank.html");
const SEARCH_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-search.html");
const HOME_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-home.html");
const HOME_BEYOND_FIXTURE: &str =
    include_str!("../../../../fixtures/hentaipaw/listing-home-beyond.html");
const SEARCH_EMPTY_FIXTURE: &str =
    include_str!("../../../../fixtures/hentaipaw/listing-search-empty.html");

fn pagination_nav() -> &'static str {
    "<nav role=\"navigation\" aria-label=\"pagination\" class=\"mx-auto flex w-full justify-center container mt-6\"><ul class=\"flex flex-row items-center gap-1 w-fit\"><li><a href=\"/?page=1\">1</a></li><li><a href=\"/?page=2\">2</a></li><li><a href=\"/?page=3\">3</a></li></ul></nav>"
}

fn pagination_nav_with_next() -> &'static str {
    "<nav role=\"navigation\" aria-label=\"pagination\" class=\"mx-auto flex w-full justify-center container mt-6\"><ul class=\"flex flex-row items-center gap-1 w-fit\"><li><a href=\"/?page=1\">1</a></li><li><a aria-label=\"next page\" href=\"/?page=2\">Next</a></li></ul></nav>"
}

fn page_with_cards_and_nav(cards: &[String], nav: &str) -> String {
    format!(
        concat!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"/><title>Sample</title></head>",
            "<body class=\"dark\"><main class=\"my-5\">",
            "<div class=\"container px-2 md:px-5 space-y-8 py-5 bg-[#1f1f1f] rounded-2xl\">",
            "<h1 class=\"text-center text-[24px] font-bold\">Sample Listing</h1>",
            "<div class=\"grid grid-cols-2 gap-2 md:gap-5 md:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5 items-center\">{cards}</div>",
            "</div>{nav}</main></body></html>"
        ),
        cards = cards.join(""),
        nav = nav,
    )
}

fn page_with_cards(cards: &[String]) -> String {
    page_with_cards_and_nav(cards, pagination_nav())
}

fn card_with_alt(
    article_id: u64,
    title: &str,
    flag: Option<&str>,
    cover_src: Option<&str>,
    alt: &str,
) -> String {
    let flag_span = flag
        .map(|code| format!("<span class=\"fi fi-{code}\"></span>"))
        .unwrap_or_default();
    let img = match cover_src {
        Some(src) => format!(
            "<img class=\"h-full w-full object-cover\" alt=\"{}\" src=\"{}\" loading=\"lazy\"/>",
            escape_html(alt),
            escape_html(src)
        ),
        None => format!(
            "<img class=\"h-full w-full object-cover\" alt=\"{}\" loading=\"lazy\"/>",
            escape_html(alt)
        ),
    };
    let escaped_title = escape_html(title);
    format!(
        concat!(
            "<a class=\"group mx-auto w-full max-w-[300px] overflow-hidden rounded-lg transition-opacity duration-300 ease-in-out hover:opacity-70\" href=\"/articles/{id}\">",
            "<div class=\"relative mx-auto aspect-[2/3]\">{img}</div>",
            "<div class=\"flex gap-2 bg-neutral-600 px-2 py-1\"><div class=\"w-fit\">{flag_span}</div><div>",
            "<div class=\"line-clamp-2 h-10 text-sm transition-colors duration-300 group-hover:text-accent\" title=\"{title}\">{title}</div>",
            "<div><p class=\"line-clamp-1 text-xs text-muted-foreground\"></p></div>",
            "</div></div></a>"
        ),
        id = article_id,
        img = img,
        flag_span = flag_span,
        title = escaped_title,
    )
}

fn card(article_id: u64, title: &str, flag: Option<&str>, cover_src: Option<&str>) -> String {
    card_with_alt(article_id, title, flag, cover_src, title)
}

/// 제목 글자와 `title` 속성이 모두 비어 제목을 읽을 수 없는 카드.
fn untitled_card(article_id: u64) -> String {
    format!(
        concat!(
            "<a class=\"group mx-auto w-full max-w-[300px] overflow-hidden rounded-lg\" href=\"/articles/{id}\">",
            "<div class=\"relative mx-auto aspect-[2/3]\"><img class=\"h-full w-full object-cover\" alt=\"\" loading=\"lazy\"/></div>",
            "<div class=\"flex gap-2 bg-neutral-600 px-2 py-1\"><div class=\"w-fit\"><span class=\"fi fi-us\"></span></div><div>",
            "<div class=\"line-clamp-2 h-10 text-sm transition-colors duration-300 group-hover:text-accent\"></div>",
            "<div><p class=\"line-clamp-1 text-xs text-muted-foreground\"></p></div>",
            "</div></div></a>"
        ),
        id = article_id,
    )
}

/// 설정된 시험 사이트에 한 **Slide**짜리 **Article**을 게시하고 Article 경로를 돌려준다.
fn publish_single_slide_article(site: &TestSite, article_id: u64, title: &str) -> String {
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.title = title.to_string();
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);
    format!("/articles/{article_id}")
}

struct FixtureCard {
    title: String,
    alt: String,
}

/// 픽스처 문서에서 그 작품 번호 카드의 제목과 `img alt`를 읽는다.
///
/// 제품 파서와 독립적으로 화면에 적힌 값을 대조하기 위한 시험 도우미다.
fn fixture_card(document: &Html, article_id: u64) -> FixtureCard {
    let selector = Selector::parse(&format!("a.group[href=\"/articles/{article_id}\"]"))
        .expect("static selector");
    let card = document
        .select(&selector)
        .next()
        .unwrap_or_else(|| panic!("fixture is missing Article card {article_id}"));
    let title_selector = Selector::parse("div.line-clamp-2").expect("static selector");
    let title_text = card
        .select(&title_selector)
        .next()
        .expect("fixture card title element")
        .text()
        .collect::<String>();
    let title = title_text.split_whitespace().collect::<Vec<_>>().join(" ");
    let img_selector = Selector::parse("img[alt]").expect("static selector");
    let alt = card
        .select(&img_selector)
        .next()
        .expect("fixture card img alt")
        .value()
        .attr("alt")
        .expect("alt attribute")
        .to_string();
    FixtureCard { title, alt }
}

/// 픽스처 카드의 `img alt="제목, 언어 이름"`에서 기대하는 정규화 언어.
fn expected_language_from_alt(alt: &str) -> Language {
    let (alt_title, language_name) = alt
        .rsplit_once(", ")
        .unwrap_or_else(|| panic!("fixture alt has no language suffix: {alt:?}"));
    assert!(!alt_title.is_empty());
    let code = match language_name {
        "中文" => "zh",
        "Español" => "es",
        "日本語" => "ja",
        "한국어" => "ko",
        "Русский" => "ru",
        "English" => "en",
        other => panic!("unknown fixture language name {other:?} in alt {alt:?}"),
    };
    Language::Mapped {
        name: language_name.to_string(),
        code: code.to_string(),
    }
}

/// 저장된 픽스처에서 기대하는 후보 수·순서·제목·언어를 카드마다 대조한다.
fn check_fixture_cards(
    fixture_html: &str,
    candidates: &[ListingCandidate],
    expected_ids: &[u64],
) -> BTreeSet<String> {
    let document = Html::parse_document(fixture_html);
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        expected_ids,
        "fixture candidates must keep the saved order"
    );
    let mut seen_codes = BTreeSet::new();
    for candidate in candidates {
        let expected = fixture_card(&document, candidate.article_id);
        assert_eq!(
            candidate.title, expected.title,
            "card {} title",
            candidate.article_id
        );
        let (alt_title, _) = expected
            .alt
            .rsplit_once(", ")
            .unwrap_or_else(|| panic!("fixture alt has no language suffix: {:?}", expected.alt));
        assert_eq!(
            expected.title, alt_title,
            "fixture img alt title for card {}",
            candidate.article_id
        );
        let expected_language = expected_language_from_alt(&expected.alt);
        assert_eq!(
            candidate.language, expected_language,
            "card {} language against alt {:?}",
            candidate.article_id, expected.alt
        );
        if let Language::Mapped { code, .. } = &candidate.language {
            seen_codes.insert(code.clone());
        }
    }
    seen_codes
}

// ---------------------------------------------------------------------------
// 목록 읽기 (계약 1~6)
// ---------------------------------------------------------------------------

/// 계약 1: #13이 인식하는 모든 **Listing** 종류가 열리고 원래 쿼리가 그대로
/// 서버에 전달된다. 다른 출처·Article URL·인식되지 않는 홈 등은 거부되고
/// 서버에 요청하지 않는다.
#[tokio::test]
async fn load_listing_accepts_every_supported_kind_and_preserves_query() {
    // 픽스처의 외부 CDN 표지 주소가 실수로 요청되지 않도록 loopback 전용 전송을 쓴다.
    let harness = EngineHarness::start_loopback_override().await;
    let site = &harness.site;
    let cases = [
        (
            "artist",
            "/artists/100001?page=2&sort=name",
            ListingKind::Artist,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "tag",
            "/tags/100003?keyword=full+color&type=popular&page=2",
            ListingKind::Tag,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "parody",
            "/parodies/100002?page=2",
            ListingKind::Parody,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "group",
            "/groups/42?page=1",
            ListingKind::Group,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "character",
            "/characters/7?page=3",
            ListingKind::Character,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "category",
            "/categories/1?type=popular&page=2",
            ListingKind::Category,
            ARTIST_FIXTURE,
            18,
        ),
        (
            "search",
            "/articles/search?keyword=full+color&type=popular&page=2",
            ListingKind::Search,
            SEARCH_FIXTURE,
            30,
        ),
        (
            "rank",
            "/articles/rank?t=daily&page=2",
            ListingKind::Rank,
            RANK_FIXTURE,
            30,
        ),
        ("home", "/?page=1", ListingKind::Home, HOME_FIXTURE, 30),
    ];

    for (index, (label, path, kind, html, expected_count)) in cases.into_iter().enumerate() {
        let url = site.url(path);
        site.serve_url(&url, TestResponse::html(html));
        let request_count_before = site.request_paths().len();
        let page = harness
            .engine
            .load_listing(&url, &format!("kind-{index}"), None)
            .await
            .unwrap_or_else(|error| panic!("{label}: load_listing failed: {error:?}"));
        assert_eq!(page.kind, kind, "{label}: Listing kind");
        assert_eq!(page.url, url, "{label}: Listing URL");
        assert_eq!(
            page.candidates.len(),
            expected_count,
            "{label}: candidate count"
        );
        let requests = site.request_paths();
        assert_eq!(
            &requests[request_count_before..],
            &[path.to_string()],
            "{label}: original query must reach the server unchanged"
        );
    }

    // 거부할 주소는 오류 코드가 InternalError이고 서버에 아무 요청도 보내지 않는다.
    let before = harness.engine.snapshot();
    let request_count_before = site.request_paths().len();
    let rejected = [
        (
            "another site origin",
            "https://example.test/artists/100001?page=2".to_string(),
        ),
        (
            "wrong scheme for the configured origin",
            site.url("/artists/100001?page=2")
                .replacen("http://", "https://", 1),
        ),
        ("Article URL", site.url("/articles/9100001")),
        ("viewer URL", site.url("/viewer?articleId=9100001&page=1")),
        ("bare home without page", site.url("/")),
        ("home without numeric page", site.url("/?foo=bar")),
        ("home with non-numeric page", site.url("/?page=abc")),
        ("tag without identifier", site.url("/tags/")),
        (
            "search with an extra path segment",
            site.url("/articles/search/extra"),
        ),
    ];
    for (index, (label, url)) in rejected.into_iter().enumerate() {
        let error = match harness
            .engine
            .load_listing(&url, &format!("rejected-{index}"), None)
            .await
        {
            Ok(page) => panic!("{label}: {url} must be rejected, got {page:?}"),
            Err(error) => error,
        };
        assert_eq!(
            error.code,
            ErrorCode::InternalError,
            "{label}: unexpected error code for {url}"
        );
        assert!(!error.message.is_empty(), "{label}: error message");
    }
    assert_eq!(
        site.request_paths().len(),
        request_count_before,
        "rejected URLs must not touch the network"
    );
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "rejected URLs must not publish a snapshot"
    );
    harness.engine.shutdown().await;
}

/// 계약 2: 붙여 넣은 한 쪽만 요청하고 쪽 이동 링크를 따라가지 않으며, 카드 순서를
/// 지키고 같은 작품 번호 카드는 한 번만 보여 준다.
#[tokio::test]
async fn load_listing_reads_only_the_requested_page_in_order_and_deduplicates_card_ids() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100042?page=2";
    let url = site.url(path);
    let next_path = "/artists/100042?page=3";
    let next_url = site.url(next_path);
    let cards = vec![
        card_with_alt(
            9_100_201,
            "First Card",
            Some("us"),
            None,
            "First Card, English",
        ),
        card_with_alt(
            9_100_202,
            "Second Card",
            Some("jp"),
            None,
            "Second Card, 日本語",
        ),
        card_with_alt(
            9_100_201,
            "Duplicate Should Not Show",
            Some("es"),
            None,
            "Duplicate Should Not Show, Español",
        ),
        card_with_alt(
            9_100_203,
            "Third Card",
            Some("cn"),
            None,
            "Third Card, 中文",
        ),
    ];
    let nav = "<nav role=\"navigation\" aria-label=\"pagination\" class=\"mx-auto flex w-full justify-center container mt-6\"><ul class=\"flex flex-row items-center gap-1 w-fit\"><li><a href=\"/artists/100042?page=1\">1</a></li><li><a aria-current=\"page\" href=\"/artists/100042?page=2\">2</a></li><li><a href=\"/artists/100042?page=3\">3</a></li></ul></nav>";
    site.serve_url(
        &url,
        TestResponse::html(page_with_cards_and_nav(&cards, nav)),
    );
    // 쪽 이동 링크를 따라갔다면 받게 될 다음 쪽도 준비해 둔다.
    site.serve_url(
        &next_url,
        TestResponse::html(page_with_cards(&[card(
            9_100_204,
            "Next Page Card",
            Some("us"),
            None,
        )])),
    );

    let page = harness
        .engine
        .load_listing(&url, "page-2", None)
        .await
        .expect("listing page");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(page.url, url);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![9_100_201, 9_100_202, 9_100_203],
        "cards keep site order and a repeated Article id appears once"
    );
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.title.as_str())
            .collect::<Vec<_>>(),
        vec!["First Card", "Second Card", "Third Card"],
        "the first card wins for a repeated Article id"
    );
    assert_eq!(
        page.candidates[0].language,
        Language::Mapped {
            name: "English".to_string(),
            code: "en".to_string()
        },
        "a later duplicate card must not overwrite the first card's language"
    );
    assert_eq!(
        site.request_paths(),
        vec![path.to_string()],
        "only the requested page is fetched; pagination links are not followed"
    );

    harness.engine.shutdown().await;
}

/// 계약 3과 4의 빈 결과: 홈 첫 쪽은 Daily Ranking을 빼고 쪽 이동이 있는 목록만
/// 읽으며, 범위를 넘은 쪽은 오류가 아닌 빈 후보이다.
#[tokio::test]
async fn home_listing_first_page_skips_daily_ranking_and_a_beyond_page_is_empty() {
    let harness = EngineHarness::start_loopback_override().await;
    let site = &harness.site;

    let first_url = site.url("/?page=1");
    site.serve_url(&first_url, TestResponse::html(HOME_FIXTURE));
    let page = harness
        .engine
        .load_listing(&first_url, "home-first", None)
        .await
        .expect("home first page");
    assert_eq!(page.snapshot, harness.engine.snapshot());
    assert_eq!(page.snapshot.revision, 0);
    assert_eq!(page.kind, ListingKind::Home);
    assert_eq!(page.url, first_url);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        (9_000_052..=9_000_081).collect::<Vec<_>>(),
        "the 10 Daily Ranking cards are excluded and the 30 paginated cards remain"
    );
    assert!(
        page.candidates
            .iter()
            .all(|candidate| !candidate.completed && !candidate.active),
        "a fresh listing has no completed or active candidates"
    );

    let beyond_url = site.url("/?page=999999");
    site.serve_url(&beyond_url, TestResponse::html(HOME_BEYOND_FIXTURE));
    let beyond = harness
        .engine
        .load_listing(&beyond_url, "home-beyond", None)
        .await
        .expect("a page beyond the range is a normal empty result");
    assert_eq!(
        beyond.snapshot,
        harness.engine.snapshot(),
        "an empty listing also reports the same-point snapshot"
    );
    assert_eq!(beyond.kind, ListingKind::Home);
    assert_eq!(beyond.url, beyond_url);
    assert!(
        beyond.candidates.is_empty(),
        "an empty grid with pagination yields no candidates"
    );

    assert_eq!(
        site.request_paths(),
        vec!["/?page=1".to_string(), "/?page=999999".to_string()],
        "only the requested home page is fetched"
    );
    harness.engine.shutdown().await;
}

/// 계약 4와 5: 저장된 artist·rank·search 픽스처를 그대로 서빙해 후보 수·순서·
/// 제목을 확인하고, 국기 매핑을 카드의 `img alt="제목, 언어 이름"`과 대조한다.
/// 결과 없는 검색은 빈 후보(`Ok`)이다.
#[tokio::test]
async fn saved_listing_fixtures_keep_order_titles_and_languages_and_empty_search_is_ok() {
    let harness = EngineHarness::start_loopback_override().await;
    let site = &harness.site;

    let artist_url = site.url("/artists/100001?page=2");
    site.serve_url(&artist_url, TestResponse::html(ARTIST_FIXTURE));
    let artist = harness
        .engine
        .load_listing(&artist_url, "fixture-artist", None)
        .await
        .expect("artist fixture");
    assert_eq!(artist.kind, ListingKind::Artist);
    assert_eq!(artist.url, artist_url);
    let artist_ids = (9_100_001..=9_100_018).collect::<Vec<_>>();
    let artist_codes = check_fixture_cards(ARTIST_FIXTURE, &artist.candidates, &artist_ids);
    assert_eq!(
        artist_codes,
        ["en", "ja", "zh"]
            .into_iter()
            .map(str::to_string)
            .collect::<BTreeSet<_>>(),
        "artist fixture flags cn/jp/us"
    );
    let rank_url = site.url("/articles/rank?t=daily&page=2");
    site.serve_url(&rank_url, TestResponse::html(RANK_FIXTURE));
    let rank = harness
        .engine
        .load_listing(&rank_url, "fixture-rank", None)
        .await
        .expect("rank fixture");
    assert_eq!(rank.kind, ListingKind::Rank);
    assert_eq!(rank.url, rank_url);
    let mut rank_ids = vec![9_100_007u64];
    rank_ids.extend(9_100_019..=9_100_047);
    let rank_codes = check_fixture_cards(RANK_FIXTURE, &rank.candidates, &rank_ids);
    assert_eq!(
        rank_codes,
        ["en", "es", "ja", "zh"]
            .into_iter()
            .map(str::to_string)
            .collect::<BTreeSet<_>>(),
        "rank fixture flags cn/es/jp/us"
    );
    let search_url = site.url("/articles/search?keyword=full+color&type=popular&page=2");
    site.serve_url(&search_url, TestResponse::html(SEARCH_FIXTURE));
    let search = harness
        .engine
        .load_listing(&search_url, "fixture-search", None)
        .await
        .expect("search fixture");
    assert_eq!(search.kind, ListingKind::Search);
    assert_eq!(search.url, search_url);
    let search_ids = (9_000_082..=9_000_111).collect::<Vec<_>>();
    let search_codes = check_fixture_cards(SEARCH_FIXTURE, &search.candidates, &search_ids);
    assert_eq!(
        search_codes,
        ["en", "es", "ja", "ko", "ru", "zh"]
            .into_iter()
            .map(str::to_string)
            .collect::<BTreeSet<_>>(),
        "all six known flags map to their Mapped language against img alt"
    );
    let empty_url = site.url("/articles/search?keyword=sample+keyword");
    site.serve_url(&empty_url, TestResponse::html(SEARCH_EMPTY_FIXTURE));
    let empty = harness
        .engine
        .load_listing(&empty_url, "fixture-search-empty", None)
        .await
        .expect("a search without results is not a layout error");
    assert_eq!(empty.kind, ListingKind::Search);
    assert_eq!(empty.url, empty_url);
    assert!(empty.candidates.is_empty());

    assert_eq!(
        site.request_paths(),
        vec![
            "/artists/100001?page=2".to_string(),
            "/articles/rank?t=daily&page=2".to_string(),
            "/articles/search?keyword=full+color&type=popular&page=2".to_string(),
            "/articles/search?keyword=sample+keyword".to_string(),
        ],
        "each fixture request keeps its original query and never fetches the external CDN cover URLs"
    );
    harness.engine.shutdown().await;
}

/// 계약 4, 5, 6: 표지 주소나 국기가 없는 카드도 목록에 남고, 모르는 국기와 국기
/// 없음은 `Language::Missing`이다. `load_listing`으로만 읽은 작품도 작업 없이
/// `get_cover`·`get_stored_cover`에 해당하는 저장소가 동작하며, 표지 주소가 없는
/// 카드는 `NotFound`이고 네트워크를 쓰지 않는다.
#[tokio::test]
async fn listing_cards_without_cover_or_flag_remain_visible_and_covering_works_without_jobs() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let with_cover = 9_100_301u64;
    let without_cover = 9_100_302u64;
    let unknown_flag = 9_100_303u64;
    let no_flag = 9_100_304u64;

    let cover_path = format!("/covers/{with_cover}.webp");
    let cover_url = site.url(&cover_path);
    site.serve(&cover_path, TestResponse::bytes(VALID_PNG.to_vec()));
    let unknown_cover_url = site.url(&format!("/covers/{unknown_flag}.webp"));
    let no_flag_cover_url = site.url(&format!("/covers/{no_flag}.webp"));

    let cards = vec![
        card_with_alt(
            with_cover,
            "Cover Card",
            Some("us"),
            Some(&cover_url),
            "Cover Card, English",
        ),
        card_with_alt(
            without_cover,
            "No Cover Card",
            Some("jp"),
            None,
            "No Cover Card, 日本語",
        ),
        card_with_alt(
            unknown_flag,
            "Unknown Flag Card",
            Some("xx"),
            Some(&unknown_cover_url),
            "Unknown Flag Card, English",
        ),
        card_with_alt(
            no_flag,
            "No Flag Card",
            None,
            Some(&no_flag_cover_url),
            "No Flag Card, 日本語",
        ),
    ];
    let path = "/artists/100301?page=2";
    let url = site.url(path);
    site.serve_url(&url, TestResponse::html(page_with_cards(&cards)));

    let page: ListingPage = harness
        .engine
        .load_listing(&url, "covers-listing", None)
        .await
        .expect("listing read");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![with_cover, without_cover, unknown_flag, no_flag],
        "cards without a cover or a flag are still shown"
    );
    assert_eq!(page.candidates[0].title, "Cover Card");
    assert_eq!(
        page.candidates[0].language,
        Language::Mapped {
            name: "English".to_string(),
            code: "en".to_string()
        }
    );
    assert_eq!(page.candidates[1].title, "No Cover Card");
    assert_eq!(
        page.candidates[1].language,
        Language::Mapped {
            name: "日本語".to_string(),
            code: "ja".to_string()
        },
        "a missing cover does not affect the language read from the flag"
    );
    assert_eq!(
        page.candidates[2].language,
        Language::Missing,
        "an unknown flag is Missing even when img alt names a language"
    );
    assert_eq!(
        page.candidates[3].language,
        Language::Missing,
        "a missing flag is Missing even when img alt names a language"
    );
    assert_eq!(
        site.request_paths(),
        vec![path.to_string()],
        "load_listing must not fetch covers in advance"
    );

    // 계약 6: 작업 없는 작품의 표지를 카드 표지 주소로 받아 저장한다.
    let fetched = harness
        .engine
        .cover_for_article(with_cover)
        .await
        .expect("cover without a Download Job");
    assert_eq!(fetched.format, CoverFormat::Png);
    assert_eq!(fetched.bytes, VALID_PNG);
    assert_eq!(
        site.request_paths(),
        vec![path.to_string(), cover_path.clone()]
    );
    let saved_file = harness
        .data_root()
        .join("covers")
        .join(with_cover.to_string());
    assert_eq!(
        std::fs::read(&saved_file).expect("saved cover file"),
        VALID_PNG
    );

    let stored = harness
        .engine
        .stored_cover_for_article(with_cover)
        .await
        .expect("stored cover without a Download Job");
    assert_eq!(stored.bytes, VALID_PNG);
    assert_eq!(
        request_count(site, &cover_path),
        1,
        "get_stored_cover reads the saved copy without the network"
    );

    // 표지 주소가 없는 카드는 NotFound이고 표지 요청을 보내지 않는다.
    let missing = harness
        .engine
        .cover_for_article(without_cover)
        .await
        .expect_err("a card without a cover URL has no cover");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(harness
        .engine
        .stored_cover_for_article(without_cover)
        .await
        .is_none());
    assert_eq!(
        site.request_paths(),
        vec![path.to_string(), cover_path.clone()],
        "a card without a cover URL must not trigger a cover request"
    );
    assert!(!harness
        .data_root()
        .join("covers")
        .join(without_cover.to_string())
        .exists());

    // 목록 읽기와 표지 받기는 작업이나 완료 기록을 만들지 않는다.
    assert!(harness.engine.snapshot().jobs.is_empty());
    assert_eq!(harness.engine.snapshot().revision, 0);
    assert!(harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History")
        .is_empty());
    harness.engine.shutdown().await;
}

/// 계약 4: 카드 일부의 작품 번호나 제목을 읽지 못하거나 격자가 없으면 조용히
/// 빼지 않고 `SiteLayoutChanged`로 알린다.
#[tokio::test]
async fn load_listing_reports_layout_changes_for_missing_grid_ids_or_titles() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;

    let grid_missing = concat!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"/><title>Sample</title></head>",
        "<body class=\"dark\"><main class=\"my-5\"><div class=\"container px-2 md:px-5 py-5\">",
        "<h1 class=\"text-center text-[24px] font-bold\">Sample Listing</h1>",
        "<p>This page no longer has a card grid.</p>",
        "</div></main></body></html>"
    )
    .to_string();

    let good = card(9_100_401, "Good Card", Some("us"), None);
    let missing_id = good.replace("href=\"/articles/9100401\"", "href=\"/articles/\"");
    let wrong_id = good.replace(
        "href=\"/articles/9100401\"",
        "href=\"/articles/not-a-number\"",
    );
    let pages = [
        ("grid missing", grid_missing),
        (
            "card missing an Article id",
            page_with_cards(&[good.clone(), missing_id]),
        ),
        (
            "card with a malformed Article id",
            page_with_cards(&[good.clone(), wrong_id]),
        ),
        (
            "card missing its title",
            page_with_cards(&[good, untitled_card(9_100_402)]),
        ),
    ];

    let path = "/artists/100450?page=2";
    let url = site.url(path);
    site.serve_sequence(
        path,
        pages
            .iter()
            .map(|(_, html)| TestResponse::html(html))
            .collect(),
    );
    let before = harness.engine.snapshot();
    for (index, (label, _)) in pages.iter().enumerate() {
        let error = match harness
            .engine
            .load_listing(&url, &format!("layout-{index}"), None)
            .await
        {
            Ok(page) => panic!("{label}: malformed listing must be rejected, got {page:?}"),
            Err(error) => error,
        };
        assert_eq!(
            error.code,
            ErrorCode::SiteLayoutChanged,
            "{label}: unexpected error code"
        );
    }
    assert_eq!(request_count(site, path), pages.len());
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "layout failures must not publish a snapshot"
    );
    harness.engine.shutdown().await;
}

/// 계약 2·4: `No results found` 제목은 카드 격자가 없는 문서에서만 빈 결과다.
/// 카드 격자가 있는 목록은 제목이 무엇이든 카드를 읽는다.
#[tokio::test]
async fn no_results_heading_is_empty_only_without_a_card_grid() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/articles/search?keyword=no+results+title";
    let url = site.url(path);
    let article_id = 9_100_701u64;
    let html = page_with_cards_and_nav(&[card(article_id, "Titled Card", Some("us"), None)], "")
        .replacen("Sample Listing", "No results found 'sample keyword'", 1);
    site.serve_url(&url, TestResponse::html(html));

    let page = harness
        .engine
        .load_listing(&url, "no-results-with-cards", None)
        .await
        .expect("a card grid must be read even with a No results found heading");
    assert_eq!(page.kind, ListingKind::Search);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![article_id],
        "cards must win over the no-results heading"
    );
    assert_eq!(page.candidates[0].title, "Titled Card");
    harness.engine.shutdown().await;
}

/// 계약 4: 제목은 제목 요소에서만 읽는다. 다른 요소의 `title` 속성은 제목이
/// 아니므로, 제목 요소에 제목이 없으면 구조가 바뀐 것으로 거부한다.
#[tokio::test]
async fn card_title_is_read_only_from_the_title_element() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100451?page=2";
    let url = site.url(path);
    let good_id = 9_100_711u64;
    let untitled_id = 9_100_712u64;
    let untitled_card = format!(
        concat!(
            "<a class=\"group\" href=\"/articles/{id}\" title=\"링크 제목\">",
            "<div class=\"relative\"><img alt=\"\" title=\"이미지 제목\" loading=\"lazy\"/></div>",
            "<div class=\"flex gap-2\"><div class=\"w-fit\"><span class=\"fi fi-us\"></span></div><div>",
            "<div class=\"line-clamp-2 h-10 text-sm\"></div>",
            "<div><p class=\"line-clamp-1 text-xs text-muted-foreground\"></p></div>",
            "</div></div></a>"
        ),
        id = untitled_id,
    );
    site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[
            card(good_id, "Good Card", Some("us"), None),
            untitled_card,
        ])),
    );

    let error = match harness
        .engine
        .load_listing(&url, "title-on-other-element", None)
        .await
    {
        Ok(page) => {
            panic!("another element's title attribute must not become the card title: {page:?}")
        }
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged);
    harness.engine.shutdown().await;
}

/// 계약 2·4: 카드 링크는 경로 전체가 작품 번호로 확정될 때만 받아들인다.
/// `/articles/{id}` 뒤에 다른 경로·쿼리·프래그먼트·문자가 붙은 링크는 구조가
/// 바뀐 것으로 거부한다.
#[tokio::test]
async fn card_links_must_be_exactly_an_article_path() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100452?page=2";
    let url = site.url(path);
    let good_id = 9_100_721u64;

    site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[card(
            good_id,
            "Exact Card",
            Some("us"),
            None,
        )])),
    );
    let page = harness
        .engine
        .load_listing(&url, "exact-article-path", None)
        .await
        .expect("an exact /articles/{id} card link is accepted");
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![good_id]
    );

    let bad_hrefs = [
        ("extra path segment", "/articles/9100722/extra"),
        ("query after the id", "/articles/9100722?page=2"),
        ("fragment after the id", "/articles/9100722#top"),
        ("slug suffix after the id", "/articles/9100722-other"),
    ];
    let pages = bad_hrefs
        .iter()
        .enumerate()
        .map(|(index, (_, href))| {
            let bad_id = 9_100_722 + index as u64;
            let bad_card = card(bad_id, "Bad Link Card", Some("us"), None).replace(
                &format!("href=\"/articles/{bad_id}\""),
                &format!("href=\"{href}\""),
            );
            TestResponse::html(page_with_cards(&[
                card(good_id, "Exact Card", Some("us"), None),
                bad_card,
            ]))
        })
        .collect();
    site.serve_sequence(path, pages);
    for (index, (label, href)) in bad_hrefs.iter().enumerate() {
        let error = match harness
            .engine
            .load_listing(&url, &format!("bad-article-path-{index}"), None)
            .await
        {
            Ok(page) => panic!("{label} ({href}) must be rejected, got {page:?}"),
            Err(error) => error,
        };
        assert_eq!(
            error.code,
            ErrorCode::SiteLayoutChanged,
            "{label} ({href}) must be a layout change"
        );
    }
    harness.engine.shutdown().await;
}

/// 계약 1과 16: 쪽 번호를 주면 제출한 **Listing** 주소의 경로와 다른 쿼리는
/// 그대로 두고 쪽 번호만 바꿔 요청한다. 쪽 번호가 없던 주소, 이미 있던 주소,
/// 홈, 쿼리가 없는 주소 모두 같은 규칙이며, 인식하지 않는 주소는 여전히
/// 요청하지 않는다.
#[tokio::test]
async fn load_listing_with_page_replaces_only_page_and_preserves_query() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let origin = site.url("/");

    let search_submitted = format!("{origin}articles/search?keyword=full color 한글&type=popular");
    let search_requested =
        "/articles/search?keyword=full%20color%20%ED%95%9C%EA%B8%80&type=popular&page=3";
    site.serve(
        search_requested,
        TestResponse::html(page_with_cards_and_nav(
            &[card(9_110_001, "Search Card", Some("us"), None)],
            pagination_nav_with_next(),
        )),
    );
    let search = harness
        .engine
        .load_listing(&search_submitted, "page-search", Some(3))
        .await
        .expect("page selected on a search URL without page");
    assert_eq!(search.kind, ListingKind::Search);
    assert_eq!(
        search.url,
        format!("{origin}articles/search?keyword=full%20color%20%ED%95%9C%EA%B8%80&type=popular"),
        "답의 URL은 제출한 주소를 정규화한 Listing 주소다"
    );
    assert_eq!(search.page, Some(3));
    assert!(search.has_next, "붙은 쪽 이동에 다음 쪽 링크가 있다");
    assert_eq!(search.snapshot, harness.engine.snapshot());

    let rank_submitted = format!("{origin}articles/rank?t=daily&page=2&keyword=%EB%84%A4%EC%BD%94");
    let rank_requested = "/articles/rank?t=daily&page=5&keyword=%EB%84%A4%EC%BD%94";
    site.serve(
        rank_requested,
        TestResponse::html(page_with_cards(&[card(
            9_110_002,
            "Rank Card",
            Some("jp"),
            None,
        )])),
    );
    let rank = harness
        .engine
        .load_listing(&rank_submitted, "page-rank", Some(5))
        .await
        .expect("page selected on a URL that already has a page");
    assert_eq!(rank.kind, ListingKind::Rank);
    assert_eq!(rank.page, Some(5));
    assert!(
        !rank.has_next,
        "쪽 번호만 있는 쪽 이동은 다음 쪽 링크가 아니다"
    );

    let home_requested = "/?page=2";
    site.serve(
        home_requested,
        TestResponse::html(page_with_cards_and_nav(
            &[card(9_110_003, "Home Card", Some("cn"), None)],
            pagination_nav_with_next(),
        )),
    );
    let home = harness
        .engine
        .load_listing(&site.url("/?page=1"), "page-home", Some(2))
        .await
        .expect("page selected on the home Listing");
    assert_eq!(home.kind, ListingKind::Home);
    assert_eq!(home.page, Some(2));
    assert!(home.has_next);

    let artist_requested = "/artists/100001?page=4";
    site.serve(
        artist_requested,
        TestResponse::html(page_with_cards_and_nav(
            &[card(9_110_004, "Artist Card", None, None)],
            "",
        )),
    );
    let artist = harness
        .engine
        .load_listing(&site.url("/artists/100001"), "page-artist", Some(4))
        .await
        .expect("page selected on a URL without a query");
    assert_eq!(artist.kind, ListingKind::Artist);
    assert_eq!(artist.page, Some(4));
    assert!(!artist.has_next, "쪽 이동이 없는 목록에는 다음 쪽이 없다");

    assert_eq!(
        site.request_paths(),
        vec![
            search_requested.to_string(),
            rank_requested.to_string(),
            home_requested.to_string(),
            artist_requested.to_string(),
        ],
        "서버는 쪽 번호만 바뀐 고정 주소를 받는다"
    );

    let before = harness.engine.snapshot();
    let request_count_before = site.request_paths().len();
    for (label, url) in [
        (
            "another site origin",
            "https://example.test/artists/100001?page=2".to_string(),
        ),
        ("Article URL", site.url("/articles/9100001")),
        ("bare home without page", site.url("/")),
        ("tag without identifier", site.url("/tags/")),
    ] {
        let error = harness
            .engine
            .load_listing(&url, &format!("page-rejected-{label}"), Some(2))
            .await
            .expect_err("쪽을 지정해도 인식하지 않는 주소는 거부한다");
        assert_eq!(
            error.code,
            ErrorCode::InternalError,
            "{label}: unexpected error code for {url}"
        );
    }
    assert_eq!(
        site.request_paths().len(),
        request_count_before,
        "거부한 주소는 쪽을 지정해도 서버에 요청하지 않는다"
    );
    assert_eq!(harness.engine.snapshot(), before);
    harness.engine.shutdown().await;
}

/// 계약 1: 인코딩된 `page` 키는 디코딩해서 쪽 번호 키로 알아보고, 다른
/// 쿼리는 순서와 인코딩을 원문 그대로 둔 채 쪽 번호만 하나로 바꾼다.
#[tokio::test]
async fn load_listing_with_page_replaces_percent_encoded_page_key() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let submitted = site.url("/?%70age=1&mypage=keep&page2=stay&keyword=a%20b");
    let requested = "/?page=2&mypage=keep&page2=stay&keyword=a%20b";
    site.serve(
        requested,
        TestResponse::html(page_with_cards_and_nav(
            &[card(9_110_005, "Encoded Card", None, None)],
            pagination_nav_with_next(),
        )),
    );

    let result = harness
        .engine
        .load_listing(&submitted, "page-encoded", Some(2))
        .await;
    assert_eq!(
        site.request_paths(),
        vec![requested.to_string()],
        "인코딩된 page 키 하나만 쪽 번호로 바꿔 요청한다"
    );
    let encoded = result.expect("page selected on a URL whose page key is percent-encoded");
    assert_eq!(encoded.kind, ListingKind::Home);
    assert_eq!(encoded.page, Some(2));
    harness.engine.shutdown().await;
}

/// 계약 4: 답의 쪽 번호와 다음 쪽 여부를 저장된 실제 자료와 빈 결과로
/// 확인한다. 작가 자료는 다음 쪽 링크가 없고, 범위를 넘은 빈 결과와 결과 없는
/// 검색에는 다음 쪽이 없다.
#[tokio::test]
async fn listing_page_reports_page_number_and_next_from_saved_fixtures() {
    let harness = EngineHarness::start_loopback_override().await;
    let site = &harness.site;

    let cases = [
        (
            "artist",
            "/artists/100001?page=2",
            ARTIST_FIXTURE,
            Some(2),
            false,
            false,
        ),
        (
            "rank",
            "/articles/rank?t=daily&page=2",
            RANK_FIXTURE,
            Some(2),
            true,
            false,
        ),
        (
            "search",
            "/articles/search?keyword=full+color&type=popular&page=2",
            SEARCH_FIXTURE,
            Some(2),
            true,
            false,
        ),
        (
            "empty search",
            "/articles/search?keyword=sample+keyword",
            SEARCH_EMPTY_FIXTURE,
            Some(1),
            false,
            true,
        ),
        ("home", "/?page=1", HOME_FIXTURE, Some(1), true, false),
        (
            "home beyond range",
            "/?page=999999",
            HOME_BEYOND_FIXTURE,
            Some(999999),
            false,
            true,
        ),
    ];
    for (index, (label, path, html, expected_page, expected_next, expected_empty)) in
        cases.into_iter().enumerate()
    {
        let url = site.url(path);
        site.serve_url(&url, TestResponse::html(html));
        let page = harness
            .engine
            .load_listing(&url, &format!("fixture-page-{index}"), None)
            .await
            .unwrap_or_else(|error| panic!("{label}: load_listing failed: {error:?}"));
        assert_eq!(page.page, expected_page, "{label}: page number");
        assert_eq!(page.has_next, expected_next, "{label}: next page");
        assert_eq!(
            page.candidates.is_empty(),
            expected_empty,
            "{label}: candidate presence"
        );
    }
    assert_eq!(
        site.request_paths(),
        vec![
            "/artists/100001?page=2".to_string(),
            "/articles/rank?t=daily&page=2".to_string(),
            "/articles/search?keyword=full+color&type=popular&page=2".to_string(),
            "/articles/search?keyword=sample+keyword".to_string(),
            "/?page=1".to_string(),
            "/?page=999999".to_string(),
        ],
        "쪽 번호를 주지 않으면 제출한 주소만 한 번씩 요청한다"
    );
    harness.engine.shutdown().await;
}

/// 계약 1과 16: 제출한 주소의 쪽 번호를 읽을 수 없거나 정수 범위를 넘어도
/// 패닉하지 않는다. 이때 답의 `page`는 `None`이고 제출한 주소를 그대로 읽으며,
/// 쪽 번호를 주면 그 값으로 고쳐 읽는다.
#[tokio::test]
async fn load_listing_reports_unreadable_or_out_of_range_page_as_null() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let cards = [card(9_120_001, "Page Card", Some("us"), None)];

    let unreadable_path = "/artists/100001?page=abc";
    site.serve(unreadable_path, TestResponse::html(page_with_cards(&cards)));
    let unreadable = harness
        .engine
        .load_listing(&site.url(unreadable_path), "unreadable-page", None)
        .await
        .expect("읽을 수 없는 쪽 번호도 문서를 그대로 읽는다");
    assert_eq!(unreadable.page, None);
    assert!(!unreadable.has_next);

    let overflow_path = "/artists/100001?page=4294967296";
    site.serve(
        overflow_path,
        TestResponse::html(page_with_cards_and_nav(&cards, pagination_nav_with_next())),
    );
    let overflow = harness
        .engine
        .load_listing(&site.url(overflow_path), "overflow-page", None)
        .await
        .expect("u32 범위를 넘은 쪽 번호도 문서를 그대로 읽는다");
    assert_eq!(overflow.page, None);
    assert!(overflow.has_next);

    let home_overflow_path = "/?page=4294967296";
    site.serve(
        home_overflow_path,
        TestResponse::html(page_with_cards(&cards)),
    );
    let home_overflow = harness
        .engine
        .load_listing(&site.url(home_overflow_path), "home-overflow-page", None)
        .await
        .expect("범위를 넘은 홈 쪽 번호도 문서를 그대로 읽는다");
    assert_eq!(home_overflow.kind, ListingKind::Home);
    assert_eq!(home_overflow.page, None);

    let replaced_path = "/artists/100001?page=7";
    site.serve(replaced_path, TestResponse::html(page_with_cards(&cards)));
    let replaced = harness
        .engine
        .load_listing(&site.url(unreadable_path), "replaced-page", Some(7))
        .await
        .expect("쪽 번호를 주면 읽을 수 없던 주소의 쪽을 고쳐 읽는다");
    assert_eq!(replaced.page, Some(7));

    assert_eq!(
        site.request_paths(),
        vec![
            unreadable_path.to_string(),
            overflow_path.to_string(),
            home_overflow_path.to_string(),
            replaced_path.to_string(),
        ],
        "쪽 번호를 주지 않으면 제출한 주소를 그대로 요청한다"
    );
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 선택 추가 (계약 10~12)
// ---------------------------------------------------------------------------

/// 계약 10: `add_listing_selection`은 `articles` 순서대로 작업을 만들고, 새 작품과
/// `redownload: true`가 섞여도 순서를 지킨다. 완료 기록에 있는 작품은
/// `redownload: false`면 `already_downloaded`, `true`면 교체 작업이 된다.
/// 현재 설정 캡처와 기존 결과 필드도 유지된다.
#[tokio::test]
async fn listing_selection_adds_jobs_in_order_with_replacement_and_history_handling() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_a = 9_100_601u64;
    let article_b = 9_100_602u64;
    let article_c = 9_100_603u64;
    let article_d = 9_100_604u64;

    for (id, title) in [
        (article_a, "Listing New A"),
        (article_b, "Listing Done B"),
        (article_c, "Listing New C"),
        (article_d, "Listing Done D"),
    ] {
        publish_single_slide_article(site, id, title);
    }

    // B와 D를 먼저 완료해 Completed History에 둔다.
    for id in [article_b, article_d] {
        let submitted = submit_one_article(&harness.engine, &article_url(site, id)).await;
        let done = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
    }

    let path = "/artists/100601?page=2";
    let url = site.url(path);
    let cards = vec![
        card(article_a, "Listing New A", Some("us"), None),
        card(article_b, "Listing Done B", Some("jp"), None),
        card(article_c, "Listing New C", Some("cn"), None),
        card(article_d, "Listing Done D", Some("es"), None),
    ];
    site.serve_url(&url, TestResponse::html(page_with_cards(&cards)));
    let page = harness
        .engine
        .load_listing(&url, "listing-10", None)
        .await
        .expect("load listing");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![article_a, article_b, article_c, article_d]
    );
    assert!(
        !page.candidates[0].completed && !page.candidates[0].active,
        "new A has no badge"
    );
    assert!(
        page.candidates[1].completed && !page.candidates[1].active,
        "completed B has the completed badge"
    );
    assert!(
        !page.candidates[2].completed && !page.candidates[2].active,
        "new C has no badge"
    );
    assert!(
        page.candidates[3].completed && !page.candidates[3].active,
        "completed D has the completed badge"
    );

    // 선택 추가는 그 시점의 설정을 작업마다 캡처한다.
    harness
        .engine
        .update_settings(Settings {
            download_root: harness.download_root(),
            metadata_sidecars: false,
            output_template: "listing/{id}".to_string(),
            output_mode: OutputMode::Folder,
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save listing settings");

    let before = harness.engine.snapshot();
    let result = harness
        .engine
        .add_listing_selection(&[
            ListingSelection {
                article_id: article_a,
                redownload: false,
            },
            ListingSelection {
                article_id: article_b,
                redownload: true,
            },
            ListingSelection {
                article_id: article_c,
                redownload: false,
            },
        ])
        .await
        .expect("add mixed listing selection");
    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![article_a, article_b, article_c],
        "Download Jobs are created in articles order even when new and redownload are mixed"
    );
    assert!(result.duplicates.is_empty());
    assert!(result.already_downloaded.is_empty());
    assert!(result.listings.is_empty());
    assert_eq!(
        result.snapshot.revision,
        before.revision + 1,
        "one selection publishes one snapshot"
    );
    let added_ids = result
        .added
        .iter()
        .map(|added| added.job_id.as_str())
        .collect::<Vec<_>>();
    let new_jobs = result
        .snapshot
        .jobs
        .iter()
        .filter(|job| added_ids.contains(&job.id.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        new_jobs
            .iter()
            .map(|job| job.id.as_str())
            .collect::<Vec<_>>(),
        added_ids,
        "the snapshot lists the added jobs in selection order"
    );
    for (job, (article_id, expected_replacement)) in
        new_jobs
            .iter()
            .zip([(article_a, false), (article_b, true), (article_c, false)])
    {
        assert_eq!(job.article_id, article_id);
        assert_eq!(
            job.is_replacement, expected_replacement,
            "only redownload:true (B) is a replacement job"
        );
        assert_eq!(job.source_url.as_str(), article_url(site, article_id));
    }

    for added in &result.added {
        let done = wait_for_terminal(&harness.engine, &added.job_id).await;
        assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
        assert_eq!(
            done.output_folder.as_deref(),
            Some(
                harness
                    .download_root()
                    .join("listing")
                    .join(added.article_id.to_string())
                    .as_path()
            ),
            "each added job captures Settings at selection time"
        );
    }
    let after_mixed = harness.engine.snapshot();
    let b_jobs = after_mixed
        .jobs
        .iter()
        .filter(|job| job.article_id == article_b)
        .collect::<Vec<_>>();
    let replacement_b = b_jobs
        .iter()
        .find(|job| job.is_replacement && job.status == JobStatus::Completed)
        .expect("completed replacement job for B");
    assert_eq!(replacement_b.id, result.added[1].job_id);
    assert_eq!(
        b_jobs.len(),
        2,
        "교체 작업이 다른 설정 경로에 저장되어 옛 결과물을 대체하지 않으므로 옛 완료 작업도 남는다"
    );
    assert!(
        harness
            .download_root()
            .join(article_b.to_string())
            .join("001.webp")
            .is_file(),
        "the old B output stays at its original path"
    );
    assert!(
        harness
            .download_root()
            .join("listing")
            .join(article_b.to_string())
            .join("001.webp")
            .is_file(),
        "the replacement B job writes under the captured settings"
    );

    // 완료 기록에 있는 D를 redownload:false로 추가하면 작업을 만들지 않는다.
    let before_already = harness.engine.snapshot();
    let already = harness
        .engine
        .add_listing_selection(&[ListingSelection {
            article_id: article_d,
            redownload: false,
        }])
        .await
        .expect("already downloaded selection is a normal result");
    assert!(already.added.is_empty());
    assert!(already.duplicates.is_empty());
    assert_eq!(already.already_downloaded.len(), 1);
    let record = &already.already_downloaded[0];
    assert_eq!(record.article_id, article_d);
    assert_eq!(record.title, "Listing Done D");
    let history_d = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History")
        .into_iter()
        .find(|entry| entry.article_id == article_d)
        .expect("completed history for D");
    assert_eq!(record.completed_at, history_d.completed_at);
    assert_eq!(record.output_folder, history_d.output_folder);
    assert_eq!(record.output_archive, history_d.output_archive);
    assert_eq!(
        already.snapshot, before_already,
        "a selection that only reports already_downloaded publishes no snapshot"
    );

    // 같은 D를 redownload:true로 추가하면 교체 작업이 생긴다.
    let forced = harness
        .engine
        .add_listing_selection(&[ListingSelection {
            article_id: article_d,
            redownload: true,
        }])
        .await
        .expect("redownload selection");
    assert_eq!(forced.added.len(), 1);
    assert_eq!(forced.added[0].article_id, article_d);
    assert!(forced.duplicates.is_empty());
    assert!(forced.already_downloaded.is_empty());
    let forced_job = forced
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == forced.added[0].job_id)
        .expect("replacement job in snapshot");
    assert!(forced_job.is_replacement);
    let completed = wait_for_terminal(&harness.engine, &forced.added[0].job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(
            harness
                .download_root()
                .join("listing")
                .join(article_d.to_string())
                .as_path()
        )
    );
    harness.engine.shutdown().await;
}

/// 계약 11: **Listing**을 읽은 뒤 추가 전에 다른 제출로 대기열에 들어간 작품은
/// `redownload: true`여도 `duplicates(already_active)`이고, 그사이 완료된 작품을
/// `redownload: false`로 추가하면 `already_downloaded`이며 다시 받지 않는다.
/// 두 건수가 모두 결과에 나타난다.
#[tokio::test]
async fn listing_selection_reports_items_that_became_active_or_completed_after_loading() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let active_id = 9_100_611u64;
    let completed_id = 9_100_612u64;
    let new_id = 9_100_613u64;

    let path = "/tags/100611?keyword=race&type=popular";
    let url = site.url(path);
    let cards = vec![
        card(active_id, "Later Active", Some("us"), None),
        card_with_alt(
            completed_id,
            "Later Completed",
            Some("jp"),
            None,
            "Later Completed, 日本語",
        ),
        card(new_id, "Still New", Some("cn"), None),
    ];
    site.serve_url(&url, TestResponse::html(page_with_cards(&cards)));
    let initial = harness
        .engine
        .load_listing(&url, "before-changes", None)
        .await
        .expect("initial listing");
    assert_eq!(initial.candidates.len(), 3);
    assert!(
        initial
            .candidates
            .iter()
            .all(|candidate| !candidate.completed && !candidate.active),
        "the listing is read before any queue changes"
    );

    // (a) 다른 제출로 active_id가 대기열에 들어간다. Article 응답을 붙잡아 둔다.
    publish_single_slide_article(site, active_id, "Later Active");
    let active_article_path = format!("/articles/{active_id}");
    let active_gate = site.hold_response(&active_article_path);
    let active_submitted = submit_one_article(&harness.engine, &article_url(site, active_id)).await;
    wait_for_condition("active Article request reaches the server", || {
        request_count(site, &active_article_path) == 1
    })
    .await;
    let active_snapshot = harness.engine.snapshot();
    assert_eq!(
        active_snapshot
            .jobs
            .iter()
            .find(|job| job.id == active_submitted.id)
            .expect("active job")
            .status,
        JobStatus::Resolving,
        "the held Article request keeps A active"
    );

    // (b) completed_id는 그사이 끝까지 받는다.
    publish_single_slide_article(site, completed_id, "Later Completed");
    let completed_submitted =
        submit_one_article(&harness.engine, &article_url(site, completed_id)).await;
    let completed_job = wait_for_terminal(&harness.engine, &completed_submitted.id).await;
    assert_eq!(
        completed_job.status,
        JobStatus::Completed,
        "{:?}",
        completed_job.error
    );
    publish_single_slide_article(site, new_id, "Still New");

    // 다시 읽으면 후보의 active/completed 표시가 현재 상태와 맞는다.
    let before_refresh = harness.engine.snapshot();
    let refreshed = harness
        .engine
        .load_listing(&url, "after-changes", None)
        .await
        .expect("refreshed listing");
    assert_eq!(
        refreshed.snapshot, before_refresh,
        "the listing snapshot is the state at the same point as completed and active"
    );
    assert_eq!(
        harness.engine.snapshot(),
        before_refresh,
        "load_listing must not publish a snapshot or bump the revision"
    );
    let candidate = |id: u64| {
        refreshed
            .candidates
            .iter()
            .find(|candidate| candidate.article_id == id)
            .unwrap_or_else(|| panic!("missing candidate {id}"))
    };
    assert!(
        candidate(active_id).active && !candidate(active_id).completed,
        "A is active"
    );
    assert!(
        candidate(completed_id).completed && !candidate(completed_id).active,
        "B is completed"
    );
    assert!(
        !candidate(new_id).active && !candidate(new_id).completed,
        "C is untouched"
    );

    let result = harness
        .engine
        .add_listing_selection(&[
            ListingSelection {
                article_id: active_id,
                redownload: true,
            },
            ListingSelection {
                article_id: completed_id,
                redownload: false,
            },
            ListingSelection {
                article_id: new_id,
                redownload: false,
            },
        ])
        .await
        .expect("selection with races");
    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![new_id],
        "only the still-new Article gets a Download Job"
    );
    assert_eq!(
        result.duplicates,
        vec![DuplicateArticle {
            article_id: active_id,
            reason: DuplicateReason::AlreadyActive,
        }],
        "an Article that became active is a duplicate even with redownload:true"
    );
    assert_eq!(
        result.already_downloaded.len(),
        1,
        "an Article that completed after loading is reported as already_downloaded"
    );
    assert_eq!(result.already_downloaded[0].article_id, completed_id);
    assert_eq!(result.already_downloaded[0].title, "Later Completed");

    let snapshot = harness.engine.snapshot();
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .filter(|job| job.article_id == active_id)
            .count(),
        1,
        "the active Article must not get a second job"
    );
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .filter(|job| job.article_id == completed_id)
            .count(),
        1,
        "the newly completed Article must not be downloaded again"
    );
    let new_job = snapshot
        .jobs
        .iter()
        .find(|job| job.article_id == new_id)
        .expect("new job");
    assert!(!new_job.is_replacement);
    let new_job_id = new_job.id.clone();

    active_gate.release();
    let active_terminal = wait_for_terminal(&harness.engine, &active_submitted.id).await;
    assert_eq!(
        active_terminal.status,
        JobStatus::Completed,
        "{:?}",
        active_terminal.error
    );
    let new_terminal = wait_for_terminal(&harness.engine, &new_job_id).await;
    assert_eq!(
        new_terminal.status,
        JobStatus::Completed,
        "{:?}",
        new_terminal.error
    );
    harness.engine.shutdown().await;
}

/// 계약 12: 한 번의 추가는 모두 저장되거나 하나도 저장되지 않는다. 두 번째 작업
/// 행의 INSERT만 거부해 첫 행까지 함께 롤백되는지 확인하고, 실패 뒤 같은 선택을
/// 다시 시도할 수 있는지 본다.
#[tokio::test]
async fn listing_selection_persists_all_jobs_atomically_and_retries_after_a_storage_failure() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_100_621u64;
    let second = 9_100_622u64;
    publish_single_slide_article(site, first, "Atomic First");
    publish_single_slide_article(site, second, "Atomic Second");

    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for failing insert trigger");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER refuse_second_listing_job BEFORE INSERT ON jobs
                 WHEN NEW.article_id = {second}
                 BEGIN SELECT RAISE(ABORT, 'second listing job blocked'); END;"
            ))
            .expect("install failing insert trigger");
    }

    let before = harness.engine.snapshot();
    let error = harness
        .engine
        .add_listing_selection(&[
            ListingSelection {
                article_id: first,
                redownload: false,
            },
            ListingSelection {
                article_id: second,
                redownload: false,
            },
        ])
        .await
        .expect_err("a failure on the second job must reject the whole selection");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("second listing job blocked"),
        "the SQLite failure should be explained: {}",
        error.message
    );
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a failed selection must not publish a snapshot"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "no worker may start for an unpersisted job"
    );
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database to verify rollback");
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
            .expect("count jobs rows");
        assert_eq!(
            count, 0,
            "the first job row must be rolled back with the failing second insert"
        );
        connection
            .execute_batch("DROP TRIGGER refuse_second_listing_job;")
            .expect("drop failing insert trigger");
    }

    let result = harness
        .engine
        .add_listing_selection(&[
            ListingSelection {
                article_id: first,
                redownload: false,
            },
            ListingSelection {
                article_id: second,
                redownload: false,
            },
        ])
        .await
        .expect("the same selection succeeds after the storage failure is gone");
    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![first, second]
    );
    for added in &result.added {
        let done = wait_for_terminal(&harness.engine, &added.job_id).await;
        assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
    }
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 보류와 취소·종료 (계약 13~15)
// ---------------------------------------------------------------------------

/// 계약 13: 목록 요청이 챌린지를 받으면 다운로드와 같은 보류를 싣고, 챌린지
/// URL을 ClearanceProvider에 넘기며, 세션을 설치하면 저절로 이어서 후보를
/// 돌려준다. 작업이 없어도 보류가 걸린다.
#[tokio::test]
async fn a_challenged_listing_uses_the_shared_hold_and_resumes_after_verification() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100401?page=2";
    let url = site.url(path);
    let cards = vec![
        card(9_100_411, "Challenged One", Some("us"), None),
        card(9_100_412, "Challenged Two", Some("jp"), None),
    ];
    site.serve_url(&url, TestResponse::html(page_with_cards(&cards)));
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(path, 1);

    let engine = harness.engine.clone();
    let listing_url = url.clone();
    let mut request =
        tokio::spawn(async move { engine.load_listing(&listing_url, "challenge-1", None).await });
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert!(held.jobs.is_empty(), "a Listing hold needs no Download Job");
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        harness.clearance.received_urls(),
        vec![Url::parse(&url).expect("valid listing URL")],
        "the provider receives the challenged Listing URL"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        request_count(site, path),
        1,
        "no new listing request is sent while the clearance hold is active"
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let page = tokio::time::timeout(Duration::from_secs(5), &mut request)
        .await
        .expect("the listing must resume after the session is installed")
        .expect("join listing task")
        .expect("resumed listing");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![9_100_411, 9_100_412]
    );
    assert_eq!(
        request_count(site, path),
        2,
        "the challenged page is retried once with the installed session"
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 계약 13: 보류를 기다리는 목록 요청을 취소하면 즉시 거부되고 다시 요청하지
/// 않는다.
#[tokio::test]
async fn cancelling_a_listing_waiting_on_a_clearance_hold_rejects_immediately() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/tags/100402?keyword=cat&type=popular";
    let url = site.url(path);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[card(
            9_100_421,
            "Held Card",
            Some("us"),
            None,
        )])),
    );
    site.challenge_path_next(path, 1);

    let engine = harness.engine.clone();
    let listing_url = url.clone();
    let mut task =
        tokio::spawn(async move { engine.load_listing(&listing_url, "cancel-hold", None).await });
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    harness.engine.cancel_listing("cancel-hold");
    let error = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("cancelling a held listing must reject promptly")
        .expect("join listing task")
        .expect_err("cancelled listing");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    wait_for_hold(&harness.engine, |hold| hold.is_none()).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        request_count(site, path),
        1,
        "a cancelled listing must not be retried after the hold is released"
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    assert!(harness.engine.snapshot().jobs.is_empty());
    harness.engine.shutdown().await;
}

/// 계약 13~14: 등록보다 먼저 온 취소는 사라지지 않는다. 서버가 챌린지로 답할
/// 목록이어도 요청을 보내지 않고, 보류나 표지 기록을 남기지 않는다.
#[tokio::test]
async fn cancelling_a_listing_before_registration_rejects_without_request_or_hold() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100407?page=2";
    let url = site.url(path);
    let article_id = 9_100_521u64;
    let cover_path = format!("/covers/{article_id}.webp");
    let cover_url = site.url(&cover_path);
    site.serve(&cover_path, TestResponse::bytes(VALID_PNG.to_vec()));
    site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[card(
            article_id,
            "Cancelled First Card",
            Some("us"),
            Some(&cover_url),
        )])),
    );
    site.challenge_path_next(path, 1);

    harness.engine.cancel_listing("cancel-before-register");
    let result = tokio::time::timeout(
        Duration::from_millis(500),
        harness
            .engine
            .load_listing(&url, "cancel-before-register", None),
    )
    .await
    .expect("a cancellation received before registration must reject immediately");
    let error = result.expect_err("a cancelled request must be rejected");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );
    assert_eq!(
        request_count(site, path),
        0,
        "a request cancelled before registration must not reach the site"
    );
    assert_eq!(request_count(site, &cover_path), 0);
    let snapshot = harness.engine.snapshot();
    assert_eq!(
        snapshot.hold, None,
        "the cancelled request must not leave a hold"
    );
    assert!(snapshot.jobs.is_empty());
    assert_eq!(snapshot.revision, 0);
    let cover_error = harness
        .engine
        .cover_for_article(article_id)
        .await
        .expect_err("the cancelled card must not be remembered as a cover");
    assert_eq!(cover_error.code, ErrorCode::NotFound);
    harness.engine.shutdown().await;
}

/// 계약 13: 연결 실패 보류(`NetworkBlocked`)는 작업이 없어도 목록 요청에 걸리고,
/// 확인 요청이 연결을 되찾으면 보류를 풀고 목록을 이어서 읽는다.
#[tokio::test]
async fn an_unreachable_listing_uses_the_network_hold_and_resumes_after_probes() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    let path = "/artists/100403?page=2";
    let url = harness.site.url(path);
    harness.site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[card(
            9_100_431,
            "Network Card",
            Some("us"),
            None,
        )])),
    );

    let engine = harness.engine.clone();
    let listing_url = url.clone();
    let mut task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "network-hold", None)
            .await
    });
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    assert!(held.jobs.is_empty());
    assert_eq!(
        harness.clearance.calls(),
        0,
        "a network hold does not start the clearance flow"
    );
    assert!(
        harness.gate.fetches.load(Ordering::SeqCst) >= 1,
        "the listing request attempted the network"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "the failed connection never reached the site"
    );
    wait_for_condition("a listing connection probe", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;

    harness.gate.recover();
    let page = tokio::time::timeout(STALL_TIMEOUT, &mut task)
        .await
        .expect("the listing must resume after the connection recovers")
        .expect("join listing task")
        .expect("resumed listing");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(
        page.candidates
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>(),
        vec![9_100_431]
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    let paths = harness.site.request_paths();
    assert!(
        !paths.is_empty() && paths.iter().all(|requested| requested == path),
        "the resumed request must be the waiting Listing URL: {paths:?}"
    );
    harness.engine.shutdown().await;
}

/// 계약 14: 응답을 붙잡은 목록 요청을 취소하면 곧바로 거부되고, 없는 requestId
/// 취소는 아무 일도 하지 않는다. 늦게 도착한 응답은 작업·표지 저장·스냅샷을
/// 바꾸지 않는다.
#[tokio::test]
async fn cancelling_a_held_listing_response_rejects_immediately_and_ignores_the_late_body() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let path = "/artists/100404?page=2";
    let url = site.url(path);
    let late_id = 9_100_501u64;
    let late_cover_path = format!("/covers/{late_id}.webp");
    let late_cover_url = site.url(&late_cover_path);
    site.serve(&late_cover_path, TestResponse::bytes(VALID_PNG.to_vec()));
    site.serve_url(
        &url,
        TestResponse::html(page_with_cards(&[card(
            late_id,
            "Late Card",
            Some("us"),
            Some(&late_cover_url),
        )])),
    );
    let gate = site.hold_response(path);

    let engine = harness.engine.clone();
    let listing_url = url.clone();
    let mut task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "held-response", None)
            .await
    });
    wait_for_condition("the held listing request reaches the server", || {
        request_count(site, path) == 1
    })
    .await;
    let before = harness.engine.snapshot();

    // 없는 requestId 취소는 아무 일도 하지 않고 다른 요청을 취소하지 않는다.
    harness.engine.cancel_listing("no-such-request");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !task.is_finished(),
        "cancelling an unknown request id must not cancel the in-flight listing"
    );
    assert_eq!(harness.engine.snapshot(), before);

    harness.engine.cancel_listing("held-response");
    let error = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("cancelling a held listing response must reject promptly")
        .expect("join listing task")
        .expect_err("cancelled listing");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );

    gate.release();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a late response after cancellation must not change the snapshot"
    );
    assert!(harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History")
        .is_empty());
    assert_eq!(request_count(site, path), 1);
    assert_eq!(
        request_count(site, &late_cover_path),
        0,
        "a cancelled listing must not request its card cover"
    );
    let cover_error = harness
        .engine
        .cover_for_article(late_id)
        .await
        .expect_err("a cancelled listing must not leave its card cover address");
    assert_eq!(cover_error.code, ErrorCode::NotFound);
    assert!(!harness
        .data_root()
        .join("covers")
        .join(late_id.to_string())
        .exists());
    harness.engine.shutdown().await;
}

/// 계약 14: 응답 대기 중이거나 챌린지 보류를 기다리는 목록 요청이 있어도
/// `shutdown`은 기다리지 않고 반환하며, 그 목록 요청은 거부된다.
#[tokio::test]
async fn shutdown_does_not_wait_for_a_held_listing_response_or_a_clearance_hold() {
    // (a) 응답을 붙잡은 목록 요청
    {
        let harness = EngineHarness::start().await;
        let site = &harness.site;
        let path = "/artists/100405?page=2";
        let url = site.url(path);
        site.serve_url(
            &url,
            TestResponse::html(page_with_cards(&[card(
                9_100_511,
                "Shutdown Card",
                Some("us"),
                None,
            )])),
        );
        let gate = site.hold_response(path);
        let engine = harness.engine.clone();
        let listing_url = url.clone();
        let mut task = tokio::spawn(async move {
            engine
                .load_listing(&listing_url, "shutdown-response", None)
                .await
        });
        wait_for_condition("the held listing request reaches the server", || {
            request_count(site, path) == 1
        })
        .await;

        tokio::time::timeout(Duration::from_millis(700), harness.engine.shutdown())
            .await
            .expect("shutdown must not wait for a slow listing HTTP response");
        let error = tokio::time::timeout(Duration::from_millis(500), &mut task)
            .await
            .expect("a listing request must end at shutdown")
            .expect("join listing task")
            .expect_err("shutdown must reject the listing request");
        assert_eq!(error.code, ErrorCode::InternalError);
        gate.release();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(harness.engine.snapshot().jobs.is_empty());
    }

    // (b) 챌린지 보류를 기다리는 목록 요청
    {
        let harness = EngineHarness::start().await;
        let site = &harness.site;
        let path = "/tags/100406?keyword=cat";
        let url = site.url(path);
        site.serve_url(
            &url,
            TestResponse::html(page_with_cards(&[card(
                9_100_512,
                "Held Shutdown Card",
                Some("jp"),
                None,
            )])),
        );
        site.challenge_path_next(path, 1);
        let engine = harness.engine.clone();
        let listing_url = url.clone();
        let mut task = tokio::spawn(async move {
            engine
                .load_listing(&listing_url, "shutdown-hold", None)
                .await
        });
        wait_for_hold(&harness.engine, |hold| {
            matches!(hold, Some(QueueHold::ClearanceRequired { .. }))
        })
        .await;

        tokio::time::timeout(Duration::from_millis(700), harness.engine.shutdown())
            .await
            .expect("shutdown must not wait for a listing clearance hold");
        let error = tokio::time::timeout(Duration::from_millis(500), &mut task)
            .await
            .expect("a held listing request must end at shutdown")
            .expect("join listing task")
            .expect_err("shutdown must reject the held listing request");
        assert_eq!(error.code, ErrorCode::InternalError);
        assert!(harness.engine.snapshot().jobs.is_empty());
    }
}

/// 계약 15: 진행 중인 **Download Job**이 있어도 목록 요청의 성공·실패·취소는 그
/// 작업의 상태와 진행률, 스냅샷 revision을 바꾸지 않는다. 보류가 걸린 경우만
/// 예외이며 여기서는 다루지 않는다.
#[tokio::test]
async fn listing_success_failure_and_cancellation_leave_a_downloading_job_untouched() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_100_631u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);
    let slide_gate = site.hold_response(&slide_path);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let downloading: DownloadJob = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.metadata.is_some() && job.status == JobStatus::Downloading
    })
    .await;
    assert!(downloading.error.is_none());
    let before = harness.engine.snapshot();
    assert_eq!(before.jobs.len(), 1);
    assert_eq!(before.jobs[0].progress.completed, 0);
    assert_eq!(before.jobs[0].progress.total, Some(1));

    // 목록 요청 성공
    let success_path = "/artists/100631?page=2";
    let success_url = site.url(success_path);
    site.serve_url(
        &success_url,
        TestResponse::html(page_with_cards(&[card(
            9_100_632,
            "Listing OK",
            Some("us"),
            None,
        )])),
    );
    let page = harness
        .engine
        .load_listing(&success_url, "listing-success", None)
        .await
        .expect("listing success");
    assert_eq!(page.candidates.len(), 1);
    assert_eq!(
        page.snapshot, before,
        "a successful listing carries the same-point snapshot without publishing"
    );
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a successful listing request must not change the Download Job or revision"
    );

    // 목록 요청 실패
    let failure_path = "/artists/100632?page=2";
    let failure_url = site.url(failure_path);
    site.serve(failure_path, TestResponse::status(404));
    let error = harness
        .engine
        .load_listing(&failure_url, "listing-failure", None)
        .await
        .expect_err("listing failure");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a failed listing request must not change the Download Job or revision"
    );

    // 목록 요청 취소
    let cancel_path = "/tags/100633?keyword=cat";
    let cancel_url = site.url(cancel_path);
    site.serve_url(
        &cancel_url,
        TestResponse::html(page_with_cards(&[card(
            9_100_633,
            "Listing Cancel",
            Some("jp"),
            None,
        )])),
    );
    let cancel_gate = site.hold_response(cancel_path);
    let engine = harness.engine.clone();
    let cancel_listing_url = cancel_url.clone();
    let mut task = tokio::spawn(async move {
        engine
            .load_listing(&cancel_listing_url, "listing-cancel", None)
            .await
    });
    wait_for_condition("the cancelled listing request reaches the server", || {
        request_count(site, cancel_path) == 1
    })
    .await;
    harness.engine.cancel_listing("listing-cancel");
    let cancel_error = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("cancelling the listing must reject promptly")
        .expect("join listing task")
        .expect_err("cancelled listing");
    assert_eq!(cancel_error.code, ErrorCode::InternalError);
    cancel_gate.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a cancelled listing must not change the Download Job or revision"
    );

    // 붙잡아 둔 Slide 응답을 풀면 진행 중이던 작업이 그대로 이어서 끝난다.
    slide_gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 1);
    assert_eq!(completed.progress.total, Some(1));
    harness.engine.shutdown().await;
}
