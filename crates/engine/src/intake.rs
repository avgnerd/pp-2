//! URL intake for the approved URL extraction contract.
//!
//! Source of truth: the comment "Decision: URL extraction contract" on
//! avgnerd/hentaipaw-downloader#13; the contract wins over this comment, the
//! code and the tests. Input is plain text.
//!
//! 1. Cut the text at every `http://` or `https://` (any case). Each piece runs
//!    to the next scheme or the end of the text.
//! 2. Keep a piece only if it starts with the exact configured site origin (any
//!    case, optional default port) directly followed by `/` or `?`. Text before
//!    a piece never affects this.
//! 3. An id is the whole leading ASCII digit run, within the current valid
//!    range, and not followed by an ASCII letter or digit.
//! 4. Article: `/articles/` plus an id. One `/` may follow, but not with an
//!    ASCII letter or digit after it. Anything else may follow. Ids are read
//!    directly as digits; no query is scanned for an Article.
//! 5. Scan a query once, left to right. Replace `&amp;` (any case) with `&` and
//!    decode nothing else. End the query before any other HTML entity: `&` +
//!    ASCII letters + `;`, `&#` + ASCII digits + `;`, or `&#x` + ASCII hex
//!    digits + `;`.
//! 6. In the same scan, also end the query at whitespace, a control character,
//!    any of `< > " ` | \ ^ { } # , ;`, a `)` or `]` with no opener inside the
//!    query, or a non-ASCII character that is not a letter or a number. Letters
//!    and numbers are Unicode's alphabetic and numeric characters, so `½` in a
//!    keyword stays.
//! 7. Viewer: `/viewer`, an optional `/`, then a query with at least one
//!    `articleId`, where every decoded `articleId` value gives the same id
//!    under rule 3.
//! 8. Listing: the path is the run of ASCII letters, digits and `-._~%+/`; an
//!    empty path directly before `?` counts as `/`. If `?` follows directly and
//!    the query contains `=`, keep the query, otherwise drop it.
//! 9. In a Listing query, values of the exact parameters `page` and `type` are
//!    runs of ASCII letters, digits, `_` and `-`. Anything after them except `&`
//!    ends the URL.
//! 10. Listing trim, repeated until stable: strip trailing `. : ? & '`, and
//!     strip `* _ ~` only if the same character is in the run of those marks
//!     directly before the URL. Keep `!`. Then apply the current Listing route
//!     checks, including a numeric `page` for the home Listing.
//! 11. Site URLs inside other URLs are therefore extracted. Site URLs that are
//!     percent-encoded, escaped or written without a scheme are not supported.
//!
//! Known limits, accepted:
//!
//! - A chat-shortened link, `https://hentaipaw.com/articles/12…`, starts 12.
//! - Attached text stays in a keyword:
//!   `https://hentaipaw.com/articles/search?keyword=cat!`,
//!   `https://hentaipaw.com/articles/search?keyword=cat입니다`, and
//!   `'https://hentaipaw.com/articles/search?keyword=cat'입니다`.
//! - A bare comma (`https://hentaipaw.com/articles/search?keyword=a,b`), or a
//!   keyword with a symbol such as `・`
//!   (`https://hentaipaw.com/articles/search?keyword=cat・dog`), cuts the
//!   keyword there.
//! - A Listing inside another URL
//!   (`https://example.org/?next=https://hentaipaw.com/articles/search?keyword=a&utm=1`)
//!   keeps the outer parameters.
//! - Raw HTML or JSON around a query, such as `&#39;` or `\u0026`, ends the
//!   query there.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::{form_urlencoded, Url};

/// JavaScript's largest safe integer (`Number.MAX_SAFE_INTEGER`): every integer
/// in `[-(2^53 - 1), 2^53 - 1]` is exactly and uniquely represented as a JS
/// number. Larger integers can still be represented exactly, but are not safe.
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
#[derive(Default)]
pub(crate) struct Intake {
    /// Every Article occurrence, including repeats and viewer-URL equivalents.
    pub articles: Vec<u64>,
    /// Supported Listing URLs, deduplicated by normalized URL.
    pub listings: Vec<Listing>,
    seen_listings: HashSet<String>,
}

struct Site<'a> {
    origin: &'a str,
    origin_with_default_port: Option<&'a str>,
}

impl Site<'_> {
    fn matches_authority(&self, authority: &str) -> bool {
        authority.eq_ignore_ascii_case(self.origin)
            || self
                .origin_with_default_port
                .is_some_and(|alternate| authority.eq_ignore_ascii_case(alternate))
    }
}

pub(crate) fn extract_intake(input: &str, site_base_url: &Url) -> Intake {
    let origin = site_base_url.origin().ascii_serialization();
    let default_port = if site_base_url.scheme() == "https" {
        443
    } else {
        80
    };
    let origin_with_default_port = (site_base_url.port_or_known_default() == Some(default_port))
        .then(|| format!("{origin}:{default_port}"));
    let site = Site {
        origin: &origin,
        origin_with_default_port: origin_with_default_port.as_deref(),
    };
    let mut intake = Intake::default();
    let bytes = input.as_bytes();
    let mut scheme = find_scheme(bytes, 0);
    while let Some(start) = scheme {
        let len = scheme_length(&bytes[start..]).expect("a found scheme has a known length");
        scheme = find_scheme(bytes, start + len);
        let end = scheme.unwrap_or(bytes.len());
        let marks = marks_len(bytes, start);
        classify_piece(
            &input[start..end],
            &input[start - marks..start],
            &site,
            &mut intake,
        );
    }
    intake
}

fn marks_len(bytes: &[u8], start: usize) -> usize {
    bytes[..start]
        .iter()
        .rev()
        .take_while(|byte| matches!(byte, b'*' | b'_' | b'~'))
        .count()
}

fn scheme_length(bytes: &[u8]) -> Option<usize> {
    if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        Some(8)
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        Some(7)
    } else {
        None
    }
}

fn find_scheme(bytes: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index + 7 <= bytes.len() {
        if matches!(bytes[index], b'h' | b'H') && scheme_length(&bytes[index..]).is_some() {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Index just past the configured origin when `piece` starts with it + `/` or `?`.
fn origin_end(piece: &str, site: &Site<'_>) -> Option<usize> {
    let scheme_len = scheme_length(piece.as_bytes())?;
    let offset = piece[scheme_len..].find(['/', '?'])?;
    let end = scheme_len + offset;
    site.matches_authority(&piece[..end]).then_some(end)
}

fn classify_piece(piece: &str, prefix: &str, site: &Site<'_>, intake: &mut Intake) {
    let Some(end) = origin_end(piece, site) else {
        return;
    };
    let rest = &piece[end..];
    if let Some(article_id) = article_id(rest).or_else(|| viewer_article_id(rest)) {
        intake.articles.push(article_id);
    } else if let Some(listing) = listing_url(rest, prefix, site) {
        if intake.seen_listings.insert(listing.url.clone()) {
            intake.listings.push(listing);
        }
    }
}

fn starts_ascii_alnum(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Rule 4: `/articles/` + id, with an optional trailing `/` lookahead.
fn article_id(rest: &str) -> Option<u64> {
    let after = rest.strip_prefix("/articles/")?;
    let (id, end) = leading_id(after)?;
    if after[end..]
        .strip_prefix('/')
        .is_some_and(starts_ascii_alnum)
    {
        return None;
    }
    Some(id)
}

/// Rule 3: the whole leading ASCII digit run, in range, not followed by ASCII alnum.
fn leading_id(text: &str) -> Option<(u64, usize)> {
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    let id = text[..end]
        .parse::<u64>()
        .ok()
        .filter(|id| (1..=MAX_ARTICLE_ID).contains(id))?;
    if starts_ascii_alnum(&text[end..]) {
        return None;
    }
    Some((id, end))
}

/// Rule 7: `/viewer`, optional `/`, query; every decoded `articleId` gives the same id.
fn viewer_article_id(rest: &str) -> Option<u64> {
    let after = rest.strip_prefix("/viewer")?;
    let raw_query = after.strip_prefix('/').unwrap_or(after).strip_prefix('?')?;
    let query = scan_query(raw_query);
    let mut found = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key.as_ref() == "articleId" {
            let (article_id, _) = leading_id(value.as_ref())?;
            if found.is_some_and(|existing| existing != article_id) {
                return None;
            }
            found = Some(article_id);
        }
    }
    found
}

/// Rules 5 and 6: scan a query once; only `&amp;` decodes.
fn scan_query(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut query = String::new();
    let (mut index, mut parens, mut brackets) = (0usize, 0usize, 0usize);
    while index < bytes.len() {
        let ch = raw[index..].chars().next().expect("query cursor");
        if ch == '&' {
            if bytes[index..].len() >= 5 && bytes[index..index + 5].eq_ignore_ascii_case(b"&amp;") {
                query.push('&');
                index += 5;
                continue;
            }
            if starts_other_entity(&bytes[index..]) {
                break;
            }
        }
        if ends_query(ch) {
            break;
        }
        match ch {
            '(' => parens += 1,
            '[' => brackets += 1,
            ')' if parens > 0 => parens -= 1,
            ']' if brackets > 0 => brackets -= 1,
            ')' | ']' => break,
            _ => {}
        }
        if !ch.is_ascii() && !ch.is_alphanumeric() {
            break;
        }
        query.push(ch);
        index += ch.len_utf8();
    }
    query
}

fn ends_query(ch: char) -> bool {
    ch.is_whitespace() || ch.is_control() || "<>\"`|\\^{}#,;".contains(ch)
}

/// Other HTML entity: `&` letters `;`, `&#` digits `;`, or `&#x` hex `;`.
fn starts_other_entity(bytes: &[u8]) -> bool {
    if bytes.first() != Some(&b'&') {
        return false;
    }
    let (mut end, allowed): (usize, fn(&u8) -> bool) = match bytes.get(1) {
        Some(b'#') if bytes.get(2) == Some(&b'x') => (3, |byte| byte.is_ascii_hexdigit()),
        Some(b'#') => (2, |byte| byte.is_ascii_digit()),
        _ => (1, |byte| byte.is_ascii_alphabetic()),
    };
    let start = end;
    while bytes.get(end).is_some_and(allowed) {
        end += 1;
    }
    end > start && bytes.get(end) == Some(&b';')
}

/// Rule 9: cut a scanned Listing query at its first bad `page` or `type` value.
fn cut_listing_query(query: String) -> String {
    let bytes = query.as_bytes();
    let mut start = 0;
    while start <= bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|&byte| byte == b'&')
            .map_or(bytes.len(), |offset| start + offset);
        let parameter = &query[start..end];
        if let Some((key, value)) = parameter.split_once('=') {
            if matches!(key, "page" | "type") {
                let run = value
                    .bytes()
                    .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                    .count();
                let bad = start + key.len() + 1 + run;
                if bad < bytes.len() && bytes[bad] != b'&' {
                    return query[..bad].to_owned();
                }
            }
        }
        if end == bytes.len() {
            break;
        }
        start = end + 1;
    }
    query
}

/// Rules 8 and 10: Listing path/query, rule 9 cut, trim, then route checks.
fn listing_url(rest: &str, prefix: &str, site: &Site<'_>) -> Option<Listing> {
    let (path, raw_query) = split_listing_path(rest);
    let mut candidate = String::with_capacity(path.len() + 1);
    candidate.push_str(path);
    if let Some(raw_query) = raw_query {
        let query = cut_listing_query(scan_query(raw_query));
        if query.contains('=') {
            candidate.push('?');
            candidate.push_str(&query);
        }
    }
    trim_listing_end(&mut candidate, prefix);
    classify_listing(&candidate, site)
}

fn split_listing_path(rest: &str) -> (&str, Option<&str>) {
    if let Some(query) = rest.strip_prefix('?') {
        return ("/", Some(query));
    }
    let end = rest
        .bytes()
        .position(|byte| !is_listing_path_byte(byte))
        .unwrap_or(rest.len());
    (&rest[..end], rest[end..].strip_prefix('?'))
}

fn is_listing_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'%' | b'+' | b'/')
}

fn trim_listing_end(candidate: &mut String, prefix: &str) {
    let has_star = prefix.contains('*');
    let has_underscore = prefix.contains('_');
    let has_tilde = prefix.contains('~');
    while let Some(last) = candidate.chars().next_back() {
        let strip = match last {
            '.' | ':' | '?' | '&' | '\'' => true,
            '*' => has_star,
            '_' => has_underscore,
            '~' => has_tilde,
            _ => false,
        };
        if !strip {
            break;
        }
        candidate.pop();
    }
}

fn classify_listing(candidate: &str, site: &Site<'_>) -> Option<Listing> {
    let url = Url::parse(&format!("{}{candidate}", site.origin)).ok()?;
    let kind = listing_kind_for_path(url.path()).or_else(|| {
        (url.path() == "/" && has_numeric_page_query(&url)).then_some(ListingKind::Home)
    })?;
    Some(Listing {
        kind,
        url: url.to_string(),
    })
}

fn listing_kind_for_path(path: &str) -> Option<ListingKind> {
    let has_identifier = |rest: &str| !rest.split('/').next().unwrap_or("").is_empty();
    if matches!(path, "/articles/search" | "/articles/search/") {
        return Some(ListingKind::Search);
    }
    if matches!(path, "/articles/rank" | "/articles/rank/") {
        return Some(ListingKind::Rank);
    }
    for (prefix, kind) in [
        ("/artists/", ListingKind::Artist),
        ("/tags/", ListingKind::Tag),
        ("/parodies/", ListingKind::Parody),
        ("/groups/", ListingKind::Group),
        ("/characters/", ListingKind::Character),
        ("/categories/", ListingKind::Category),
    ] {
        if path.strip_prefix(prefix).is_some_and(has_identifier) {
            return Some(kind);
        }
    }
    None
}

fn has_numeric_page_query(url: &Url) -> bool {
    url.query_pairs().any(|(key, value)| {
        key == "page" && !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// 입력 전체가 설정된 사이트의 **Listing** URL 하나로 인식되면 그 정규화 결과를
/// 돌려준다.
///
/// `load_listing`처럼 화면이 넘긴 주소 하나를 받는 경계에서 쓴다. 주소 안에
/// 다른 글자가 섞였거나, Article URL이거나, 설정된 사이트 밖이면 `None`이다.
pub(crate) fn recognized_listing(input: &str, site_base_url: &Url) -> Option<Listing> {
    let normalized = input.parse::<Url>().ok()?.to_string();
    let intake = extract_intake(&normalized, site_base_url);
    if !intake.articles.is_empty() || intake.listings.len() != 1 {
        return None;
    }
    let listing = intake.listings.into_iter().next()?;
    (listing.url == normalized).then_some(listing)
}

/// 카드 링크의 경로 전체가 `/articles/{id}`일 때만 작품 번호를 읽는다.
///
/// 붙여 넣은 글의 주소를 찾는 [`article_id`]와 달리 뒤에 다른 경로·쿼리·문자가
/// 붙은 링크는 받아들이지 않는다.
pub(crate) fn card_article_id(href: &str) -> Option<u64> {
    let digits = href.strip_prefix("/articles/")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<u64>()
        .ok()
        .filter(|id| (1..=MAX_ARTICLE_ID).contains(id))
}
