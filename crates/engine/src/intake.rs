use serde::{Deserialize, Serialize};
use url::Url;

/// Largest integer that is exactly representable as a JavaScript number.
pub(crate) const MAX_ARTICLE_ID: u64 = 9_007_199_254_740_991;

/// A supported **Listing** view on the configured site origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingKind {
    Artist,
    Tag,
    Parody,
    Group,
    Character,
    Category,
    Search,
    Rank,
    Home,
}

/// A recognized **Listing** URL with its original query parameters preserved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub kind: ListingKind,
    pub url: String,
}

/// URLs recognized in one submission, in order of appearance.
pub(crate) struct Intake {
    /// Every Article occurrence, including repeats and viewer-URL equivalents.
    pub articles: Vec<u64>,
    /// Supported Listing URLs, deduplicated by normalized URL.
    pub listings: Vec<Listing>,
}

pub(crate) fn extract_intake(input: &str, site_base_url: &Url) -> Intake {
    let mut articles = Vec::new();
    let listings = Vec::new();

    for token in input.split_whitespace() {
        let token = token.trim_matches(|character: char| {
            matches!(
                character,
                '(' | ')'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '"'
                    | '\''
                    | '`'
                    | '.'
                    | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
            )
        });
        if token.is_empty() {
            continue;
        }
        let decoded = token.replace("&amp;", "&");
        let Ok(url) = Url::parse(&decoded) else {
            continue;
        };
        if url.origin() != site_base_url.origin() {
            continue;
        }
        if let Some(article_id) = classify_article(&url) {
            articles.push(article_id);
        }
    }

    Intake { articles, listings }
}

fn classify_article(url: &Url) -> Option<u64> {
    let segments = url.path_segments()?.collect::<Vec<_>>();
    match segments.as_slice() {
        ["articles", raw] | ["articles", raw, ""] => parse_article_id(raw),
        _ => None,
    }
}

fn parse_article_id(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>()
        .ok()
        .filter(|article_id| *article_id > 0 && *article_id <= MAX_ARTICLE_ID)
}
