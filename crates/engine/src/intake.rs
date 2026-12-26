use std::borrow::Cow;
use std::collections::HashSet;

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
    let mut listings = Vec::new();
    let mut seen_listings = HashSet::new();
    let bytes = input.as_bytes();
    let mut cursor = 0;

    while cursor < bytes.len() {
        let Some(start) = find_next_scheme(bytes, cursor) else {
            break;
        };
        if !is_plausible_start(bytes, start) {
            cursor = start + 1;
            continue;
        }
        let on_site = candidate_origin_is_site(input, start, site_base_url);
        let end = scan_candidate_end(bytes, start, on_site);
        let decoded = decode_html_ampersands(&input[start..end]);
        let candidate = trim_trailing_punctuation(&decoded);
        if let Ok(url) = Url::parse(candidate) {
            if url.origin() == site_base_url.origin() {
                match classify_url(&url) {
                    Some(ClassifiedUrl::Article(article_id)) => articles.push(article_id),
                    Some(ClassifiedUrl::Listing(listing)) => {
                        if seen_listings.insert(listing.url.clone()) {
                            listings.push(listing);
                        }
                    }
                    None => {}
                }
            }
        }
        cursor = end.max(start + 1);
    }

    Intake { articles, listings }
}

/// Finds the next `http://` or `https://` occurrence, case-insensitively.
fn find_next_scheme(bytes: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index < bytes.len() {
        let byte = bytes[index];
        if (byte == b'h' || byte == b'H') && starts_with_scheme(&bytes[index..]) {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn starts_with_scheme(bytes: &[u8]) -> bool {
    (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
}

/// Rejects a scheme that is only part of a longer word or of another URL's
/// query/path, such as `nothttps://` or `evil.test/?next=https://...`.
fn is_plausible_start(bytes: &[u8], start: usize) -> bool {
    if start == 0 {
        return true;
    }
    let previous = bytes[start - 1];
    if previous.is_ascii_alphanumeric() || matches!(previous, b'+' | b'-' | b'_') {
        return false;
    }
    if matches!(previous, b'=' | b'&' | b'?' | b'/' | b'%') && looks_like_outer_url(bytes, start) {
        return false;
    }
    true
}

fn looks_like_outer_url(bytes: &[u8], start: usize) -> bool {
    let prefix_start = start.saturating_sub(512);
    let mut cursor = start;
    while cursor > prefix_start {
        let byte = bytes[cursor - 1];
        let boundary = byte.is_ascii_whitespace()
            || !byte.is_ascii()
            || matches!(
                byte,
                b'<' | b'>'
                    | b'"'
                    | b'\''
                    | b'`'
                    | b'('
                    | b'['
                    | b'{'
                    | b')'
                    | b']'
                    | b'}'
                    | b'|'
                    | b'\\'
                    | b'^'
            );
        if boundary {
            break;
        }
        cursor -= 1;
    }
    let prefix = &bytes[cursor..start];
    prefix
        .iter()
        .any(|&byte| matches!(byte, b'.' | b'/' | b'?' | b'&' | b':'))
}

/// Decides whether the candidate beginning at `start` is on the configured
/// origin without scanning its whole path/query. A non-site candidate is
/// consumed as one token, so a site URL inside another site's query is never
/// extracted.
fn candidate_origin_is_site(input: &str, start: usize, site_base_url: &Url) -> bool {
    let rest = &input[start..];
    let Some(scheme_end) = rest.find("://").map(|index| index + 3) else {
        return false;
    };
    let tail = &rest[scheme_end..];
    let authority_len = authority_length(tail);
    if authority_len == 0 {
        return false;
    }
    let authority_url = format!("{}/", &rest[..scheme_end + authority_len]);
    Url::parse(&authority_url)
        .map(|url| url.origin() == site_base_url.origin())
        .unwrap_or(false)
}

fn authority_length(tail: &str) -> usize {
    let bytes = tail.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'[' {
            // An IPv6 host literal keeps its brackets and optional port.
            index += 1;
            while index < bytes.len() && bytes[index] != b']' {
                index += 1;
            }
            if index < bytes.len() {
                index += 1;
            }
            continue;
        }
        if !is_authority_byte(bytes[index]) {
            break;
        }
        index += 1;
    }
    index
}

fn is_authority_byte(byte: u8) -> bool {
    byte.is_ascii_graphic()
        && !matches!(
            byte,
            b'/' | b'?'
                | b'#'
                | b'\\'
                | b'('
                | b')'
                | b'['
                | b']'
                | b','
                | b';'
                | b'<'
                | b'>'
                | b'"'
                | b'\''
                | b'`'
                | b'{'
                | b'}'
                | b'|'
                | b'^'
        )
}

/// Scans one URL candidate in a single forward pass. Whitespace and non-ASCII
/// text end the candidate (so Korean particles after a URL are not included);
/// quotes and angle brackets are delimiters; parentheses and square brackets
/// may appear inside the URL while balanced. On a site-origin candidate, a
/// comma or semicolon followed immediately by another scheme ends the URL so
/// several URLs can share a line without spaces.
fn scan_candidate_end(bytes: &[u8], start: usize, on_site: bool) -> usize {
    let mut index = start;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if !is_url_byte(byte) {
            break;
        }
        match byte {
            b'(' => paren_depth += 1,
            b')' => {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            b'[' => bracket_depth += 1,
            b']' => {
                if bracket_depth == 0 {
                    break;
                }
                bracket_depth -= 1;
            }
            b',' | b';' if on_site && starts_with_scheme(&bytes[index + 1..]) => break,
            _ => {}
        }
        index += 1;
    }
    index
}

fn is_url_byte(byte: u8) -> bool {
    byte.is_ascii_graphic()
        && !matches!(
            byte,
            b'<' | b'>' | b'"' | b'\'' | b'`' | b'{' | b'}' | b'|' | b'\\' | b'^'
        )
}

/// Restores HTML-escaped ampersands in a candidate before URL parsing.
fn decode_html_ampersands(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        let tail = &rest[index..];
        match decode_entity(tail) {
            Some((length, decoded)) => {
                output.push(decoded);
                rest = &tail[length..];
            }
            None => {
                output.push('&');
                rest = &tail[1..];
            }
        }
    }
    output.push_str(rest);
    Cow::Owned(output)
}

fn decode_entity(tail: &str) -> Option<(usize, char)> {
    for (entity, decoded) in [("&amp;", '&'), ("&#38;", '&'), ("&#x26;", '&')] {
        if tail.len() >= entity.len() && tail[..entity.len()].eq_ignore_ascii_case(entity) {
            return Some((entity.len(), decoded));
        }
    }
    None
}

/// Drops sentence punctuation that trails a URL and closing brackets that are
/// not balanced inside it. Runs in linear time over the candidate.
fn trim_trailing_punctuation(candidate: &str) -> &str {
    let bytes = candidate.as_bytes();
    let mut end = bytes.len();
    let mut paren_balance: i64 = bytes
        .iter()
        .map(|&byte| match byte {
            b'(' => 1,
            b')' => -1,
            _ => 0,
        })
        .sum();
    let mut bracket_balance: i64 = bytes
        .iter()
        .map(|&byte| match byte {
            b'[' => 1,
            b']' => -1,
            _ => 0,
        })
        .sum();

    loop {
        let before = end;
        while end > 0
            && matches!(
                bytes[end - 1],
                b'.' | b',' | b';' | b':' | b'!' | b'?' | b'*'
            )
        {
            end -= 1;
        }
        while end > 0 && bytes[end - 1] == b')' && paren_balance < 0 {
            end -= 1;
            paren_balance += 1;
        }
        while end > 0 && bytes[end - 1] == b']' && bracket_balance < 0 {
            end -= 1;
            bracket_balance += 1;
        }
        if end == before {
            break;
        }
    }
    &candidate[..end]
}

fn classify_article(url: &Url) -> Option<u64> {
    let segments = url.path_segments()?.collect::<Vec<_>>();
    match segments.as_slice() {
        ["articles", raw] | ["articles", raw, ""] => parse_article_id(raw),
        _ => None,
    }
}

/// A URL on the configured origin that the intake knows how to route.
enum ClassifiedUrl {
    Article(u64),
    Listing(Listing),
}

fn classify_url(url: &Url) -> Option<ClassifiedUrl> {
    if let Some(article_id) = classify_article(url).or_else(|| classify_viewer_article(url)) {
        return Some(ClassifiedUrl::Article(article_id));
    }
    classify_listing(url).map(ClassifiedUrl::Listing)
}

/// `/viewer?articleId={digits}` is the same Article as `/articles/{digits}`.
/// `page` is optional and may appear in any parameter order; other parameters
/// are ignored for identity. Repeated `articleId` values must agree.
fn classify_viewer_article(url: &Url) -> Option<u64> {
    let segments = url.path_segments()?.collect::<Vec<_>>();
    if !matches!(segments.as_slice(), ["viewer"] | ["viewer", ""]) {
        return None;
    }
    let mut raw_ids = url
        .query_pairs()
        .filter(|(key, _)| key == "articleId")
        .map(|(_, value)| value.into_owned());
    let first = raw_ids.next()?;
    let article_id = parse_article_id(&first)?;
    if raw_ids.all(|other| other == first) {
        Some(article_id)
    } else {
        None
    }
}

fn classify_listing(url: &Url) -> Option<Listing> {
    let segments = url.path_segments()?.collect::<Vec<_>>();
    let kind = match segments.as_slice() {
        ["artists", ..] => Some(ListingKind::Artist),
        ["tags", ..] => Some(ListingKind::Tag),
        ["parodies", ..] => Some(ListingKind::Parody),
        ["groups", ..] => Some(ListingKind::Group),
        ["characters", ..] => Some(ListingKind::Character),
        ["categories", ..] => Some(ListingKind::Category),
        ["articles", "search"] | ["articles", "search", ""] => Some(ListingKind::Search),
        ["articles", "rank"] | ["articles", "rank", ""] => Some(ListingKind::Rank),
        _ => None,
    }
    .or_else(|| (url.path() == "/" && has_numeric_page_query(url)).then_some(ListingKind::Home))?;

    // Normalization keeps the path and the query in their original order but
    // drops a fragment, which never identifies a different Listing.
    let mut normalized = url.clone();
    normalized.set_fragment(None);
    Some(Listing {
        kind,
        url: normalized.to_string(),
    })
}

fn has_numeric_page_query(url: &Url) -> bool {
    url.query_pairs().any(|(key, value)| {
        key == "page" && !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn parse_article_id(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>()
        .ok()
        .filter(|article_id| *article_id > 0 && *article_id <= MAX_ARTICLE_ID)
}
