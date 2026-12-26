//! URL intake for the approved URL extraction contract.
//!
//! Source of truth: the comment "Decision: URL extraction contract" on
//! avgnerd/hentaipaw-downloader#13; the contract wins over this comment, the
//! code and the tests. Input is plain text.
//!
//! Rules in order: cut at every `http(s)://` (any case); keep a piece only when
//! it starts with the exact configured site origin (any case, optional default
//! port) directly followed by `/` or `?`. An id is the whole leading ASCII digit
//! run in `1..=MAX_ARTICLE_ID`, not followed by an ASCII letter or digit.
//! Article: `/articles/` + id, read directly from the digits (no query scan);
//! one `/` may follow unless an ASCII letter or digit follows it; anything else
//! may. Query scan: `&amp;` (any case) becomes `&` and nothing else decodes;
//! end before any other HTML entity
//! (`&` letters `;`, `&#` digits `;`, `&#x` hex `;`), whitespace, control,
//! `< > " ` | \ ^ { } # , ;`, an unmatched `)`/`]`, or a non-ASCII
//! non-letter/digit. Viewer: `/viewer`, optional `/`, a query with at least one
//! `articleId`, every decoded value giving the same id. Listing: path run
//! `[A-Za-z0-9-._~%+/]` (empty before `?` is `/`), keep a following query only
//! if it has `=`; exact `page`/`type` values are `[A-Za-z0-9_-]*`, anything
//! after except `&` ends the URL; trim trailing `. : ? & '`, and `* _ ~` only
//! when that character is in the mark run directly before the URL (keep `!`),
//! then apply route checks (home needs numeric `page`). Site URLs inside other
//! URLs are extracted; encoded, escaped or schemeless ones are not.
//!
//! Known limits: `/articles/12…` keeps 12; attached text stays in a keyword
//! (`cat!`, `cat입니다`, `'cat'입니다`); a bare comma or `・` cuts a keyword;
//! nested Listings keep outer parameters; raw `&#39;` or `\u0026` ends a query.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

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
type Site<'a> = (&'a str, Option<&'a str>);
fn matches_authority(site: Site<'_>, authority: &str) -> bool {
    authority.eq_ignore_ascii_case(site.0)
        || site
            .1
            .is_some_and(|alternate| authority.eq_ignore_ascii_case(alternate))
}
pub(crate) fn extract_intake(input: &str, site_base_url: &Url) -> Intake {
    let origin = site_base_url.origin().ascii_serialization();
    let default = if site_base_url.scheme() == "https" {
        443
    } else {
        80
    };
    let alternate = (site_base_url.port_or_known_default() == Some(default))
        .then(|| format!("{origin}:{default}"));
    let site: Site<'_> = (&origin, alternate.as_deref());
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
    let end = piece[scheme_len..]
        .find(['/', '?'])
        .map_or(piece.len(), |offset| scheme_len + offset);
    if !matches!(piece.as_bytes().get(end), Some(b'/' | b'?')) {
        return None;
    }
    matches_authority(*site, &piece[..end]).then_some(end)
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
/// Rule 7: `/viewer`, optional `/`, query; every `articleId` gives the same id.
fn viewer_article_id(rest: &str) -> Option<u64> {
    let after = rest.strip_prefix("/viewer")?;
    let query = scan_query(
        after.strip_prefix('/').unwrap_or(after).strip_prefix('?')?,
        QueryMode::Viewer,
    );
    let mut found = None;
    for parameter in query.split('&') {
        let (key, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        if key == "articleId" {
            let (article_id, _) = leading_id(value)?;
            if found.is_some_and(|existing| existing != article_id) {
                return None;
            }
            found = Some(article_id);
        }
    }
    found
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum QueryMode {
    Viewer,
    Listing,
}
/// Rules 5, 6 and 9: one query scan; only `&amp;` decodes.
fn scan_query(raw: &str, mode: QueryMode) -> String {
    let listing = mode == QueryMode::Listing;
    let bytes = raw.as_bytes();
    let mut query = String::new();
    let (mut index, mut parens, mut brackets) = (0usize, 0usize, 0usize);
    let (mut key_start, mut in_value, mut restricted) = (0usize, false, false);
    while index < bytes.len() {
        let ch = raw[index..].chars().next().expect("query cursor");
        if ch == '&' {
            if bytes[index..].len() >= 5 && bytes[index..index + 5].eq_ignore_ascii_case(b"&amp;") {
                query.push('&');
                index += 5;
                if listing {
                    key_start = query.len();
                    in_value = false;
                    restricted = false;
                }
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
        if listing
            && restricted
            && ch != '&'
            && !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        {
            break;
        }
        query.push(ch);
        index += ch.len_utf8();
        if listing && ch == '&' {
            key_start = query.len();
            in_value = false;
            restricted = false;
        } else if listing && !in_value && ch == '=' {
            in_value = true;
            restricted = matches!(&query[key_start..query.len() - 1], "page" | "type");
        }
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
/// Rules 8 and 10: Listing path/query, trim, then route checks.
fn listing_url(rest: &str, prefix: &str, site: &Site<'_>) -> Option<Listing> {
    let (path, raw_query) = split_listing_path(rest);
    let mut candidate = String::with_capacity(path.len() + 1);
    candidate.push_str(path);
    if let Some(raw_query) = raw_query {
        let query = scan_query(raw_query, QueryMode::Listing);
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
    while let Some(last) = candidate.chars().next_back() {
        let strip = matches!(last, '.' | ':' | '?' | '&' | '\'')
            || (matches!(last, '*' | '_' | '~') && prefix.contains(last));
        if !strip {
            break;
        }
        candidate.pop();
    }
}
fn classify_listing(candidate: &str, site: &Site<'_>) -> Option<Listing> {
    let url = Url::parse(&format!("{}{candidate}", site.0)).ok()?;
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
