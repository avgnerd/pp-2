//! **Listing** 문서 한 쪽에서 **Listing Candidate**를 읽는다.
//!
//! 사이트의 카드는 어떤 `h1`의 형제인 `div.grid` 바로 아래의
//! `a[href^="/articles/"]`다. 홈 첫 쪽의 `Daily Ranking`은 `h1`과 감싸는 구조가
//! 다르고 쪽 이동이 없으므로, 홈에서는 쪽 이동이 붙은 격자만 읽는다.
//!
//! 결과 없는 검색은 `No results found`로 시작하는 `h1`만 있고 격자와 쪽 이동이
//! 없다. 범위를 넘은 쪽은 빈 격자와 쪽 이동이 남는다. 이 둘은 오류가 아니라 빈
//! 후보이며, 그 밖에 격자나 카드의 작품 번호·제목을 읽지 못하면 구조가 바뀐
//! 것이다.

use std::collections::HashSet;

use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::error::SiteLayoutError;
use crate::intake::{card_article_id, ListingKind};
use crate::language::normalize_language;
use crate::model::Language;
use crate::text::collapse_whitespace;

/// 한 카드에서 읽은 값. 표지 주소와 언어는 없을 수 있다.
pub(crate) struct ParsedCandidate {
    pub article_id: u64,
    pub title: String,
    pub language: Language,
    pub cover_url: Option<Url>,
}

/// 한 쪽 **Listing** 문서를 읽어 사이트 순서대로 후보를 돌려준다.
///
/// 같은 작품 번호의 카드가 여러 번 나오면 처음 카드만 남긴다.
pub(crate) fn parse_listing(
    html: &str,
    document_url: &Url,
    kind: ListingKind,
) -> Result<Vec<ParsedCandidate>, SiteLayoutError> {
    let document = Html::parse_document(html);
    if has_no_results_heading(&document) {
        return Ok(Vec::new());
    }

    let grids = document
        .select(&selector("div.grid"))
        .filter(|grid| has_sibling_h1(*grid))
        .collect::<Vec<_>>();
    let grid = select_grid(&grids, kind)?;
    let cards = grid.child_elements().collect::<Vec<_>>();
    if cards.is_empty() {
        if has_pagination_near(grid) {
            return Ok(Vec::new());
        }
        return Err(SiteLayoutError::new(
            "The Listing card grid is empty and has no pagination",
        ));
    }

    let mut seen = HashSet::new();
    let mut candidates = Vec::with_capacity(cards.len());
    for card in cards {
        let Some(href) = card.value().attr("href") else {
            return Err(SiteLayoutError::new(
                "The Listing card grid contains an element that is not an Article card",
            ));
        };
        if card.value().name() != "a" || !href.starts_with("/articles/") {
            return Err(SiteLayoutError::new(
                "The Listing card grid contains an element that is not an Article card",
            ));
        }
        let article_id = card_article_id(href).ok_or_else(|| {
            SiteLayoutError::new("A Listing card link does not contain a valid Article id")
        })?;
        let title = card_title(card)
            .ok_or_else(|| SiteLayoutError::new("A Listing card is missing its title"))?;
        let language = card_language(card);
        let cover_url = card_cover_url(card, document_url);
        if seen.insert(article_id) {
            candidates.push(ParsedCandidate {
                article_id,
                title,
                language,
                cover_url,
            });
        }
    }
    Ok(candidates)
}

fn has_no_results_heading(document: &Html) -> bool {
    document.select(&selector("h1")).any(|heading| {
        collapse_whitespace(&heading.text().collect::<String>()).starts_with("No results found")
    })
}

/// 격자의 부모가 `h1`을 직접 자녀로 가진다. `Daily Ranking`처럼 `h1`과 격자
/// 사이에 다른 래퍼가 있으면 여기서 걸러진다.
fn has_sibling_h1(grid: ElementRef<'_>) -> bool {
    let Some(parent) = grid.parent().and_then(ElementRef::wrap) else {
        return false;
    };
    parent
        .child_elements()
        .any(|child| child.value().name() == "h1")
}

fn select_grid<'a>(
    grids: &[ElementRef<'a>],
    kind: ListingKind,
) -> Result<ElementRef<'a>, SiteLayoutError> {
    if grids.is_empty() {
        return Err(SiteLayoutError::new(
            "No Listing card grid was found next to a heading",
        ));
    }
    if grids.len() == 1 {
        if kind == ListingKind::Home && !has_pagination_near(grids[0]) {
            return Err(SiteLayoutError::new(
                "The home Listing has no paginated card grid",
            ));
        }
        return Ok(grids[0]);
    }
    let mut paginated = grids
        .iter()
        .copied()
        .filter(|grid| has_pagination_near(*grid));
    match (paginated.next(), paginated.next()) {
        (Some(grid), None) => Ok(grid),
        (None, _) => Err(SiteLayoutError::new(
            "More than one Listing card grid was found and none has pagination",
        )),
        (Some(_), Some(_)) => Err(SiteLayoutError::new(
            "More than one paginated Listing card grid was found",
        )),
    }
}

/// 쪽 이동 표시가 이 격자와 같은 목록 묶음에 붙어 있는지 본다.
fn has_pagination_near(grid: ElementRef<'_>) -> bool {
    let pagination = selector(r#"nav[aria-label="pagination"]"#);
    if grid
        .next_siblings()
        .filter_map(ElementRef::wrap)
        .any(|sibling| is_pagination_nav(sibling))
    {
        return true;
    }
    let Some(container) = grid.parent().and_then(ElementRef::wrap) else {
        return false;
    };
    if container.select(&pagination).next().is_some() {
        return true;
    }
    container
        .next_siblings()
        .filter_map(ElementRef::wrap)
        .any(|sibling| is_pagination_nav(sibling))
}

fn is_pagination_nav(element: ElementRef<'_>) -> bool {
    element.value().name() == "nav" && element.value().attr("aria-label") == Some("pagination")
}

fn card_title(card: ElementRef<'_>) -> Option<String> {
    for title in card.select(&selector("div.line-clamp-2")) {
        let text = collapse_whitespace(&title.text().collect::<String>());
        if !text.is_empty() {
            return Some(text);
        }
        let attr = collapse_whitespace(title.value().attr("title").unwrap_or_default());
        if !attr.is_empty() {
            return Some(attr);
        }
    }
    for element in card.select(&selector("[title]")) {
        let attr = collapse_whitespace(element.value().attr("title").unwrap_or_default());
        if !attr.is_empty() {
            return Some(attr);
        }
    }
    None
}

/// 국기 클래스로 언어를 정한다. 국기가 없거나 모르는 국기면 `Missing`이다.
fn card_language(card: ElementRef<'_>) -> Language {
    for span in card.select(&selector("span")) {
        let Some(classes) = span.value().attr("class") else {
            continue;
        };
        for class in classes.split_whitespace() {
            if let Some(code) = class.strip_prefix("fi-") {
                let name = match code {
                    "cn" => "中文",
                    "es" => "Español",
                    "jp" => "日本語",
                    "kr" => "한국어",
                    "ru" => "Русский",
                    "us" => "English",
                    _ => return Language::Missing,
                };
                return normalize_language(Some(name));
            }
        }
    }
    Language::Missing
}

fn card_cover_url(card: ElementRef<'_>, document_url: &Url) -> Option<Url> {
    let src = card
        .select(&selector("img[src]"))
        .next()?
        .value()
        .attr("src")?
        .trim();
    if src.is_empty() {
        return None;
    }
    let url = document_url.join(src).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

fn selector(css: &str) -> Selector {
    Selector::parse(css)
        .unwrap_or_else(|error| panic!("invalid static selector {css:?}: {error:?}"))
}
