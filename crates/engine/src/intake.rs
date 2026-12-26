//! URL intake.
//!
//! Entities are decoded once (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` and
//! numeric 34/38/39/60/62, leading zeros allowed). Chunks split at Unicode
//! whitespace/control characters, `<`, `>`, a backtick, `|`, `^` and `\`;
//! nothing reaches across a chunk.
//!
//! A URL has an **extent** and, on-site only, a **content**:
//!
//! * **Extent** — how far the URL reaches; everything inside is consumed and no other URL starts there.
//!   * Before a query: runs through Korean and balanced brackets; ends at an unmatched closing bracket, a quote, or before a new scheme directly after a path-illegal character (non-ASCII, bracket, quote, `,`, `;`).
//!   * `?` opens at once when the URL so far is all legal URL characters; after prose only when `=` follows before the next scheme. A `?` that does not open ends the extent.
//!   * Without a scheme: text opens a query at once when all legal URL characters with `/`; otherwise only when `=` follows before the next scheme and it has `/` or a `.` between two ASCII letters/digits. Colon or ellipsis alone is not enough.
//!   * While a query is open, schemes do not start URLs. It ends only at the chunk end, `,`/`;` directly before a scheme, an unmatched closing bracket, or a quote: a quote directly after `=` is a quoted value up to its matching quote; any other `"` ends the URL; any other `'` belongs unless the URL was opened by `'`. On-site, non-ASCII ends inside the value of a whole key exactly `articleId`, `page` or `type`.
//!   * Fragments (`#`) share query boundary handling but carry no keys.
//! * **Content** — the on-site URL parsed: read the path from the authority end to the first path-illegal character; if that happens before the query, drop the query. Trim trailing punctuation and the matched emphasis run; keep the credentials rule and Listing identifier requirement.

use std::borrow::Cow;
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
pub(crate) struct Intake {
    /// Every Article occurrence, including repeats and viewer-URL equivalents.
    pub articles: Vec<u64>,
    /// Supported Listing URLs, deduplicated by normalized URL.
    pub listings: Vec<Listing>,
}

pub(crate) fn extract_intake(input: &str, site_base_url: &Url) -> Intake {
    let decoded = decode_html_entities(input);
    let mut intake = Intake {
        articles: Vec::new(),
        listings: Vec::new(),
    };
    let mut seen_listings = HashSet::new();
    for chunk in decoded
        .split(is_chunk_boundary)
        .filter(|chunk| !chunk.is_empty())
    {
        scan_chunk(chunk, site_base_url, &mut intake, &mut seen_listings);
    }
    intake
}

fn is_chunk_boundary(character: char) -> bool {
    character.is_whitespace()
        || character.is_control()
        || matches!(character, '<' | '>' | '`' | '|' | '^' | '\\')
}

/// Characters that may appear unescaped in a URL.
fn is_legal_url_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(character)
}

/// Characters that may stand unescaped in a path. Non-ASCII text, quotes,
/// brackets, `,`, `;` and the query/fragment delimiters stop the content path.
fn is_path_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || "-._~:/@!$&*+=%".contains(character)
}

fn has_dot_between_alnum(text: &str) -> bool {
    text.as_bytes().windows(3).any(|window| {
        window[1] == b'.' && window[0].is_ascii_alphanumeric() && window[2].is_ascii_alphanumeric()
    })
}

#[derive(Default)]
struct BracketDepths {
    parens: usize,
    brackets: usize,
    braces: usize,
}

impl BracketDepths {
    fn open(&mut self, bracket: char) {
        match bracket {
            '(' => self.parens += 1,
            '[' => self.brackets += 1,
            '{' => self.braces += 1,
            _ => {}
        }
    }

    fn close(&mut self, bracket: char) -> bool {
        let depth = match bracket {
            ')' => &mut self.parens,
            ']' => &mut self.brackets,
            '}' => &mut self.braces,
            _ => return false,
        };
        if *depth == 0 {
            return false;
        }
        *depth -= 1;
        true
    }
}

fn bracket_step(depths: &mut BracketDepths, character: char) -> Option<bool> {
    match character {
        '(' | '[' | '{' => {
            depths.open(character);
            Some(true)
        }
        ')' | ']' | '}' => Some(depths.close(character)),
        _ => None,
    }
}

fn separator_before_scheme(bytes: &[u8], index: usize) -> bool {
    matches!(bytes[index], b',' | b';') && starts_with_scheme(&bytes[index + 1..])
}

/// Positions needed for the "before the next scheme" lookaheads in rules 4/5.
struct ChunkHints {
    schemes: Vec<usize>,
    equals: Vec<usize>,
}

impl ChunkHints {
    fn new(chunk: &str) -> Self {
        let bytes = chunk.as_bytes();
        let schemes = (0..bytes.len())
            .filter(|&index| {
                matches!(bytes[index], b'h' | b'H') && starts_with_scheme(&bytes[index..])
            })
            .collect();
        let equals = (0..bytes.len())
            .filter(|&index| bytes[index] == b'=')
            .collect();
        Self { schemes, equals }
    }

    fn has_equals_before_next_scheme(&self, question: usize, chunk_len: usize) -> bool {
        let next = self.schemes.partition_point(|&scheme| scheme <= question);
        let next_scheme = self.schemes.get(next).copied().unwrap_or(chunk_len);
        let equals = self.equals.partition_point(|&equals| equals <= question);
        self.equals
            .get(equals)
            .is_some_and(|&equals| equals < next_scheme)
    }
}

/// Rule 4: `?` opens at once when the URL so far is all legal URL characters;
/// after prose it opens only when `=` follows before the next scheme.
fn url_query_opens(chunk: &str, hints: &ChunkHints, url_start: usize, question: usize) -> bool {
    if chunk[url_start..question].chars().all(is_legal_url_char) {
        return true;
    }
    hints.has_equals_before_next_scheme(question, chunk.len())
}

/// Rule 5: text without a scheme opens a query at once when it is all legal URL
/// characters containing `/`, otherwise only with a following `=` plus a
/// qualifying dot or `/`.
fn schemeless_query_opens(
    chunk: &str,
    hints: &ChunkHints,
    prefix_start: usize,
    question: usize,
) -> bool {
    let before = &chunk[prefix_start..question];
    if before.chars().all(is_legal_url_char) && before.contains('/') {
        return true;
    }
    if !before.contains('/') && !has_dot_between_alnum(before) {
        return false;
    }
    hints.has_equals_before_next_scheme(question, chunk.len())
}

struct Extent {
    end: usize,
    path_start: usize,
    on_site: bool,
    has_credentials: bool,
    query_start: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailKind {
    Query,
    Fragment,
    Schemeless,
}

/// Shared scanner for query, fragment and scheme-less query tails: separators
/// before a scheme, brackets and quotes follow one implementation.
struct Tail<'a> {
    text: &'a str,
    opened_by_single_quote: bool,
    kind: TailKind,
    on_site: bool,
    key_start: usize,
    in_value: bool,
    special_value: bool,
}

impl<'a> Tail<'a> {
    fn query(text: &'a str, opened_by_single_quote: bool, on_site: bool, key_start: usize) -> Self {
        Self {
            text,
            opened_by_single_quote,
            kind: TailKind::Query,
            on_site,
            key_start,
            in_value: false,
            special_value: false,
        }
    }

    fn fragment(text: &'a str, opened_by_single_quote: bool) -> Self {
        Self {
            kind: TailKind::Fragment,
            ..Self::query(text, opened_by_single_quote, false, 0)
        }
    }

    fn schemeless(text: &'a str) -> Self {
        Self {
            kind: TailKind::Schemeless,
            ..Self::query(text, false, false, 0)
        }
    }

    fn scan(mut self, depths: &mut BracketDepths, mut index: usize) -> usize {
        let bytes = self.text.as_bytes();
        while index < bytes.len() {
            let character = self.text[index..]
                .chars()
                .next()
                .expect("tail cursor is a character boundary");

            if separator_before_scheme(bytes, index) {
                return index;
            }
            if let Some(matched) = bracket_step(depths, character) {
                if !matched {
                    return index;
                }
                index += 1;
                continue;
            }
            if matches!(character, '"' | '\'') {
                if index > 0 && bytes[index - 1] == b'=' {
                    let stop = self.kind == TailKind::Query
                        && self.on_site
                        && self.in_value
                        && self.special_value;
                    let (end, ended) = quoted_end(self.text, character, index + 1, stop);
                    if ended {
                        return end;
                    }
                    index = end;
                    continue;
                }
                if character == '"' || self.opened_by_single_quote {
                    return index;
                }
                index += 1;
                continue;
            }
            if character == '#' && self.kind != TailKind::Schemeless {
                self.kind = TailKind::Fragment;
                index += 1;
                continue;
            }
            if self.kind == TailKind::Query {
                if character == '&' {
                    self.key_start = index + 1;
                    self.in_value = false;
                    self.special_value = false;
                } else if character == '=' && !self.in_value {
                    self.in_value = true;
                    self.special_value = self.on_site
                        && matches!(
                            &self.text[self.key_start..index],
                            "articleId" | "page" | "type"
                        );
                } else if !character.is_ascii() && self.in_value && self.special_value {
                    return index;
                }
            }
            index += character.len_utf8();
        }
        bytes.len()
    }
}

/// Returns the index after a matching quote (or the chunk end when unclosed)
/// and whether the on-site special-value exception stopped earlier at a
/// non-ASCII character.
fn quoted_end(
    text: &str,
    quote: char,
    after_open: usize,
    stop_at_non_ascii: bool,
) -> (usize, bool) {
    let mut index = after_open;
    while index < text.len() {
        let character = text[index..]
            .chars()
            .next()
            .expect("quoted value cursor is a character boundary");
        if character == quote {
            return (index + 1, false);
        }
        if stop_at_non_ascii && !character.is_ascii() {
            return (index, true);
        }
        index += character.len_utf8();
    }
    (text.len(), false)
}

fn can_start_url(chunk: &str, start: usize) -> bool {
    if start == 0 {
        return true;
    }
    let previous = chunk[..start]
        .chars()
        .next_back()
        .expect("a scheme start is a non-empty prefix boundary");
    !(previous.is_ascii_alphanumeric() || matches!(previous, '+' | '-'))
}

fn scan_chunk(
    chunk: &str,
    site_base_url: &Url,
    intake: &mut Intake,
    seen_listings: &mut HashSet<String>,
) {
    let bytes = chunk.as_bytes();
    let hints = ChunkHints::new(chunk);
    let mut index = 0;
    let mut prefix_start = 0;

    while index < bytes.len() {
        let character = chunk[index..]
            .chars()
            .next()
            .expect("chunk cursor is a character boundary");

        if character == '?' {
            if schemeless_query_opens(chunk, &hints, prefix_start, index) {
                index = Tail::schemeless(chunk).scan(&mut BracketDepths::default(), index + 1);
                prefix_start = index;
                continue;
            }
            index += 1;
            continue;
        }

        if starts_with_scheme(&bytes[index..]) && can_start_url(chunk, index) {
            let extent = scan_extent(chunk, &hints, index, site_base_url);
            if extent.on_site && !extent.has_credentials {
                let opener = emphasis_run_before(bytes, index);
                let classified = content_end(chunk, index, &extent, opener)
                    .and_then(|end| Url::parse(&chunk[index..end]).ok())
                    .filter(|url| {
                        url.origin() == site_base_url.origin()
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
                    .and_then(|url| classify_url(&url));
                match classified {
                    Some(ClassifiedUrl::Article(article_id)) => intake.articles.push(article_id),
                    Some(ClassifiedUrl::Listing(listing)) => {
                        if seen_listings.insert(listing.url.clone()) {
                            intake.listings.push(listing);
                        }
                    }
                    None => {}
                }
            }
            index = extent.end.max(index + 1);
            prefix_start = index;
            continue;
        }

        index += character.len_utf8();
    }
}

fn scan_extent(chunk: &str, hints: &ChunkHints, start: usize, site_base_url: &Url) -> Extent {
    let bytes = chunk.as_bytes();
    let scheme_len = scheme_length(&bytes[start..]).expect("candidate starts with a scheme");
    let mut path_start = start + scheme_len;
    while path_start < bytes.len() && !matches!(bytes[path_start], b'/' | b'?' | b'#') {
        path_start += 1;
    }
    let authority = &chunk[start..path_start];
    let has_credentials = authority.contains('@');
    let on_site = Url::parse(&format!("{authority}/"))
        .is_ok_and(|url| url.origin() == site_base_url.origin());

    let opened_by_single_quote = start > 0 && bytes[start - 1] == b'\'';
    let mut depths = BracketDepths::default();
    let mut query_start = None;
    let mut index = start + scheme_len;

    while index < bytes.len() {
        let character = chunk[index..]
            .chars()
            .next()
            .expect("extent cursor is a character boundary");

        if separator_before_scheme(bytes, index) {
            break;
        }
        match character {
            '?' if url_query_opens(chunk, hints, start, index) => {
                query_start = Some(index);
                index = Tail::query(chunk, opened_by_single_quote, on_site, index + 1)
                    .scan(&mut depths, index + 1);
                break;
            }
            '?' => break,
            '#' => {
                index = Tail::fragment(chunk, opened_by_single_quote).scan(&mut depths, index + 1);
                break;
            }
            '(' | '[' | '{' | ')' | ']' | '}' => {
                if bracket_step(&mut depths, character) == Some(false) {
                    break;
                }
                index += 1;
                if starts_with_scheme(&bytes[index..]) {
                    break;
                }
            }
            '"' | '\'' => break,
            _ => {
                index += character.len_utf8();
                if !is_path_char(character) && starts_with_scheme(&bytes[index..]) {
                    break;
                }
            }
        }
    }

    Extent {
        end: index,
        path_start,
        on_site,
        has_credentials,
        query_start,
    }
}

/// Content: scan the path from the authority end to its first non-path
/// character. If that happens before the query, the query is dropped; otherwise
/// a legal path includes the query (and any fragment) in the parsed content.
fn content_end(chunk: &str, start: usize, extent: &Extent, opener: &[u8]) -> Option<usize> {
    let path_limit = extent.query_start.unwrap_or(extent.end);
    if extent.path_start > path_limit {
        return None;
    }
    let content_limit = chunk[extent.path_start..path_limit]
        .char_indices()
        .find(|&(_, character)| !is_path_char(character))
        .map_or(extent.end, |(offset, _)| extent.path_start + offset);
    let end = trim_candidate_end(chunk.as_bytes(), start, content_limit, opener);
    (end > start).then_some(end)
}

/// Returns the contiguous emphasis run (`_`, `*`, `~`) directly before the
/// scheme. A matching run at the content's end is trimmed later.
fn emphasis_run_before(bytes: &[u8], start: usize) -> &[u8] {
    let mut run_start = start;
    while run_start > 0 && matches!(bytes[run_start - 1], b'_' | b'*' | b'~') {
        run_start -= 1;
    }
    &bytes[run_start..start]
}

fn scheme_length(bytes: &[u8]) -> Option<usize> {
    (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        .then_some(8)
        .or_else(|| (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://")).then_some(7))
}

fn starts_with_scheme(bytes: &[u8]) -> bool {
    scheme_length(bytes).is_some()
}

/// Drops sentence punctuation that trails a URL and a matched emphasis run.
/// A trailing `_` or `~` without an opener stays part of the URL.
fn trim_candidate_end(bytes: &[u8], start: usize, mut end: usize, opener: &[u8]) -> usize {
    loop {
        let before = end;
        while end > start && b".,;:!?*".contains(&bytes[end - 1]) {
            end -= 1;
        }
        if !opener.is_empty()
            && end >= start + opener.len()
            && bytes[end - opener.len()..end] == *opener
        {
            end -= opener.len();
        }
        if end == before {
            break;
        }
    }
    end
}

/// Restores HTML entities that matter to URL boundaries: `&amp;`, `&lt;`,
/// `&gt;`, `&quot;`, `&apos;`, and numeric 34, 38, 39, 60, 62 (decimal or hex,
/// with any number of leading zeros). Unknown entities stay literal.
fn decode_html_entities(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    for (index, _) in input.match_indices('&') {
        if let Some((length, character)) = decode_entity_at(bytes, index) {
            output.push_str(&input[copied..index]);
            output.push(character);
            copied = index + length;
        }
    }
    output.push_str(&input[copied..]);
    Cow::Owned(output)
}

fn decode_entity_at(bytes: &[u8], start: usize) -> Option<(usize, char)> {
    let rest = &bytes[start..];
    for (entity, decoded) in [
        (b"&amp;".as_slice(), '&'),
        (b"&lt;".as_slice(), '<'),
        (b"&gt;".as_slice(), '>'),
        (b"&quot;".as_slice(), '"'),
        (b"&apos;".as_slice(), '\''),
    ] {
        if rest.len() >= entity.len() && rest[..entity.len()].eq_ignore_ascii_case(entity) {
            return Some((entity.len(), decoded));
        }
    }
    if !rest.starts_with(b"&#") {
        return None;
    }
    let (radix, digits_start) = if matches!(rest.get(2).copied(), Some(b'x' | b'X')) {
        (16, 3)
    } else {
        (10, 2)
    };
    let end = rest[digits_start..]
        .iter()
        .position(|&byte| {
            if radix == 16 {
                !byte.is_ascii_hexdigit()
            } else {
                !byte.is_ascii_digit()
            }
        })
        .map_or(rest.len(), |offset| digits_start + offset);
    if end == digits_start || rest.get(end) != Some(&b';') {
        return None;
    }
    let code = parse_entity_code(&rest[digits_start..end], radix)?;
    let decoded = [(34, '"'), (38, '&'), (39, '\''), (60, '<'), (62, '>')]
        .into_iter()
        .find_map(|(code_value, character)| (code_value == code).then_some(character))?;
    Some((end + 1, decoded))
}

fn parse_entity_code(digits: &[u8], radix: u32) -> Option<u32> {
    digits.iter().try_fold(0u32, |value, &digit| {
        let digit = match digit {
            b'0'..=b'9' => u32::from(digit - b'0'),
            b'a'..=b'f' if radix == 16 => u32::from(digit - b'a' + 10),
            b'A'..=b'F' if radix == 16 => u32::from(digit - b'A' + 10),
            _ => return None,
        };
        value.checked_mul(radix)?.checked_add(digit)
    })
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
    let path = url.path();
    let kind = listing_kind_for_path(path).or_else(|| {
        (url.path() == "/" && has_numeric_page_query(url)).then_some(ListingKind::Home)
    })?;

    // Normalization keeps the path and the query in their original order but
    // drops a fragment, which never identifies a different Listing.
    let normalized = if url.fragment().is_some() {
        let mut stripped = url.clone();
        stripped.set_fragment(None);
        stripped.to_string()
    } else {
        url.to_string()
    };
    Some(Listing {
        kind,
        url: normalized,
    })
}

fn listing_kind_for_path(path: &str) -> Option<ListingKind> {
    let has_identifier = |rest: &str| !rest.split('/').next().unwrap_or("").is_empty();

    if path == "/articles/search" || path == "/articles/search/" {
        return Some(ListingKind::Search);
    }
    if path == "/articles/rank" || path == "/articles/rank/" {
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

fn parse_article_id(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>()
        .ok()
        .filter(|article_id| *article_id > 0 && *article_id <= MAX_ARTICLE_ID)
}
