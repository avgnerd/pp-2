//! URL intake.
//!
//! **Input**
//! * Decode HTML entities once before scanning: `&amp;`, `&lt;`, `&gt;`,
//!   `&nbsp;`, `&quot;`, `&apos;`, numeric 38/60/62/160 and numeric quotes
//!   34/39 (decimal or hex, leading zeros allowed).
//! * `&nbsp;` and `&#160;` (hex 160 too) become a space.
//! * `\u0026` becomes `&`; unknown entities stay literal.
//! * Keep quote entities distinct from raw quotes during the extent scan. They
//!   become plain quotes only in content.
//! * Split text into chunks at Unicode whitespace/control characters, `<`, `>`,
//!   backtick, `|`, `^` and `\`. Nothing reaches across a chunk.
//!
//! **Extent**
//! * A URL directly after a quote is wrapped. It ends at the next quote of the
//!   same kind and spelling (raw or entity); all other quotes inside belong.
//! * A URL directly after an opening bracket is wrapped. It ends at the
//!   matching closing bracket.
//! * A quote directly after `=` opens a quoted value unless it is the URL's
//!   (or wrapped schemeless query's) own closing quote. `,` or `;` before a
//!   scheme does not split inside that value; elsewhere it still splits.
//! * Before a query, Korean and balanced brackets belong.
//! * Before a query, an unmatched closing bracket ends the URL.
//! * Before a query, a quote ends the URL unless it directly follows `=`. A
//!   quote-wrapped URL's own closing quote also ends it; all its other quotes
//!   belong.
//! * Before a query, a new scheme after a path-illegal character ends the URL.
//!   An emphasis run between them does not hide that boundary.
//! * `?` opens a query at once when the URL so far is all legal URL
//!   characters. After prose it opens only when `=` follows before the next
//!   scheme. A `?` that does not open ends the extent.
//! * Schemeless text opens a query when it is all legal URL characters with
//!   `/`, or when `=` follows before the next scheme and it has `/` or a `.`
//!   between two ASCII letters/digits. A colon or ellipsis alone is not enough.
//!   Schemeless query text directly after a quote is wrapped too.
//! * While a query is open, schemes do not start URLs. The query ends at chunk
//!   end, a `,`/`;` before a scheme (unless inside an after-`=` quoted value),
//!   an unmatched closing bracket, or according to the quote rules above.
//! * On-site, non-ASCII ends the extent inside the value of a whole key
//!   exactly `articleId`, `page` or `type`, even inside a quoted value.
//! * Fragments (`#`) switch to fragment handling. They share boundary handling
//!   but carry no keys and no non-ASCII special case.
//! * If a URL ends at the quote or bracket that wrapped it, trailing
//!   punctuation in its query text is kept. In a path it is trimmed.
//!
//! **Content**
//! * Read the path from the authority end to its first path-illegal character.
//!   If that is before the query, the query is dropped.
//! * Emphasis is matched before punctuation is trimmed, in the same or mirrored
//!   order.
//! * Keep the credentials rule and the Listing identifier requirement.
//!
//! **Scanning**
//! * Scan forward only. Update the schemeless prefix state in place.
//! * Move the scheme and `=` lookahead positions monotonically through
//!   per-chunk lists.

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
    let decoded = decode_input(input);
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

/// Internal scan-time stand-ins for HTML quote entities. `quote_token` keeps
/// them distinct from raw quotes; they become plain quotes only in content.
const ENTITY_DOUBLE_QUOTE: char = '\u{E000}';
const ENTITY_SINGLE_QUOTE: char = '\u{E001}';

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuoteKind {
    Double,
    Single,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct QuoteToken {
    kind: QuoteKind,
    entity: bool,
}

fn quote_token(character: char) -> Option<QuoteToken> {
    match character {
        '"' => Some(QuoteToken {
            kind: QuoteKind::Double,
            entity: false,
        }),
        '\'' => Some(QuoteToken {
            kind: QuoteKind::Single,
            entity: false,
        }),
        ENTITY_DOUBLE_QUOTE => Some(QuoteToken {
            kind: QuoteKind::Double,
            entity: true,
        }),
        ENTITY_SINGLE_QUOTE => Some(QuoteToken {
            kind: QuoteKind::Single,
            entity: true,
        }),
        _ => None,
    }
}

/// Characters that may appear unescaped in a URL.
fn is_legal_url_char(character: char) -> bool {
    character == ENTITY_SINGLE_QUOTE
        || character.is_ascii_alphanumeric()
        || "-._~:/?#[]@!$&'()*+,;=%".contains(character)
}

/// Characters that may stand unescaped in a path. Non-ASCII text, quotes,
/// brackets, `,`, `;` and the query/fragment delimiters stop the content path.
fn is_path_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || "-._~:/@!$&*+=%".contains(character)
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

    fn depth(&self, bracket: char) -> usize {
        match bracket {
            '(' => self.parens,
            '[' => self.brackets,
            '{' => self.braces,
            _ => 0,
        }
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

fn bracket_closes(wrapper: char, character: char) -> bool {
    matches!((wrapper, character), ('(', ')') | ('[', ']') | ('{', '}'))
}

fn scheme_after_emphasis(bytes: &[u8], mut index: usize) -> bool {
    while index < bytes.len() && matches!(bytes[index], b'_' | b'*' | b'~') {
        index += 1;
    }
    starts_with_scheme(&bytes[index..])
}

fn separator_before_scheme(bytes: &[u8], index: usize) -> bool {
    matches!(bytes[index], b',' | b';') && scheme_after_emphasis(bytes, index + 1)
}

/// Per-chunk scheme and `=` positions for the "before the next scheme"
/// lookaheads. Questions arrive in forward order, so both cursors move through
/// these lists monotonically.
struct ChunkHints {
    schemes: Vec<usize>,
    equals: Vec<usize>,
    scheme_cursor: usize,
    equals_cursor: usize,
    len: usize,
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
        Self {
            schemes,
            equals,
            scheme_cursor: 0,
            equals_cursor: 0,
            len: chunk.len(),
        }
    }

    fn has_equals_before_next_scheme(&mut self, question: usize) -> bool {
        while self.scheme_cursor < self.schemes.len()
            && self.schemes[self.scheme_cursor] <= question
        {
            self.scheme_cursor += 1;
        }
        let next_scheme = self
            .schemes
            .get(self.scheme_cursor)
            .copied()
            .unwrap_or(self.len);
        while self.equals_cursor < self.equals.len() && self.equals[self.equals_cursor] <= question
        {
            self.equals_cursor += 1;
        }
        self.equals
            .get(self.equals_cursor)
            .is_some_and(|&equals| equals < next_scheme)
    }
}

/// A `?` opens at once when the URL so far is all legal URL characters; after
/// prose it opens only when `=` follows before the next scheme.
fn url_query_opens(url_is_legal: bool, hints: &mut ChunkHints, question: usize) -> bool {
    url_is_legal || hints.has_equals_before_next_scheme(question)
}

/// Prefix state for schemeless query opening, updated as the outer scan moves
/// forward instead of rescanning the prefix at every `?`.
#[derive(Clone, Copy)]
struct PrefixSnapshot {
    all_legal: bool,
    has_slash: bool,
    has_qualifying_dot: bool,
    previous: [Option<char>; 2],
}

impl PrefixSnapshot {
    fn new() -> Self {
        Self {
            all_legal: true,
            has_slash: false,
            has_qualifying_dot: false,
            previous: [None, None],
        }
    }

    fn push(&mut self, character: char) {
        if self.previous[0].is_some_and(|c| c.is_ascii_alphanumeric())
            && self.previous[1] == Some('.')
            && character.is_ascii_alphanumeric()
        {
            self.has_qualifying_dot = true;
        }
        self.previous = [self.previous[1], Some(character)];
        self.all_legal &= is_legal_url_char(character);
        self.has_slash |= character == '/';
    }

    fn opens(&self, hints: &mut ChunkHints, question: usize) -> bool {
        if self.all_legal && self.has_slash {
            return true;
        }
        if !self.has_slash && !self.has_qualifying_dot {
            return false;
        }
        hints.has_equals_before_next_scheme(question)
    }
}

/// A quote opener can wrap schemeless query text. `suffix` tracks only the
/// non-empty, all-legal run directly after the last quote token, so opening
/// does not need to rescan that run at `?`.
#[derive(Clone, Copy)]
struct PrefixState {
    current: PrefixSnapshot,
    last_quote: Option<QuoteToken>,
    suffix: PrefixSnapshot,
    suffix_nonempty: bool,
}

impl PrefixState {
    fn new() -> Self {
        Self {
            current: PrefixSnapshot::new(),
            last_quote: None,
            suffix: PrefixSnapshot::new(),
            suffix_nonempty: false,
        }
    }

    fn push(&mut self, character: char) {
        let token = quote_token(character);
        if let Some(token) = token {
            self.last_quote = Some(token);
            self.suffix = PrefixSnapshot {
                previous: self.current.previous,
                ..PrefixSnapshot::new()
            };
            self.suffix_nonempty = false;
        }
        self.current.push(character);
        if token.is_none() && self.last_quote.is_some() {
            self.suffix.push(character);
            self.suffix_nonempty = true;
        }
    }

    fn wrapper_quote(&self) -> Option<QuoteToken> {
        let token = self.last_quote?;
        (self.suffix_nonempty && self.suffix.all_legal).then_some(token)
    }

    fn query_opens(&self, hints: &mut ChunkHints, question: usize) -> bool {
        if self.current.opens(hints, question) {
            return true;
        }
        self.wrapper_quote().is_some() && self.suffix.opens(hints, question)
    }
}

struct Extent {
    end: usize,
    path_start: usize,
    on_site: bool,
    has_credentials: bool,
    query_start: Option<usize>,
    query_punctuation_kept: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TailKind {
    Query,
    Fragment,
    Schemeless,
}

#[derive(Clone, Copy)]
struct TailEnd {
    end: usize,
    ended_at_wrapper: bool,
    kind: TailKind,
}

/// Shared scanner for query, fragment and scheme-less query tails: separators
/// before a scheme, brackets and quote rules follow one implementation.
struct Tail<'a> {
    text: &'a str,
    kind: TailKind,
    on_site: bool,
    key_start: usize,
    in_value: bool,
    special_value: bool,
    wrapper_quote: Option<QuoteToken>,
    wrapper_bracket: Option<char>,
}

impl<'a> Tail<'a> {
    fn query(
        text: &'a str,
        on_site: bool,
        key_start: usize,
        wrapper_quote: Option<QuoteToken>,
        wrapper_bracket: Option<char>,
    ) -> Self {
        Self {
            text,
            kind: TailKind::Query,
            on_site,
            key_start,
            in_value: false,
            special_value: false,
            wrapper_quote,
            wrapper_bracket,
        }
    }

    fn fragment(
        text: &'a str,
        wrapper_quote: Option<QuoteToken>,
        wrapper_bracket: Option<char>,
    ) -> Self {
        Self {
            kind: TailKind::Fragment,
            ..Self::query(text, false, 0, wrapper_quote, wrapper_bracket)
        }
    }

    fn schemeless(text: &'a str, wrapper_quote: Option<QuoteToken>) -> Self {
        Self {
            kind: TailKind::Schemeless,
            ..Self::query(text, false, 0, wrapper_quote, None)
        }
    }

    fn finish(&self, end: usize, ended_at_wrapper: bool) -> TailEnd {
        TailEnd {
            end,
            ended_at_wrapper,
            kind: self.kind,
        }
    }

    fn scan(mut self, depths: &mut BracketDepths, mut index: usize) -> TailEnd {
        let bytes = self.text.as_bytes();
        while index < bytes.len() {
            let character = self.text[index..]
                .chars()
                .next()
                .expect("tail cursor is a character boundary");

            if separator_before_scheme(bytes, index) {
                return self.finish(index, false);
            }
            if let Some(matched) = bracket_step(depths, character) {
                if !matched {
                    return self.finish(index, false);
                }
                if self.wrapper_bracket.is_some_and(|wrapper| {
                    bracket_closes(wrapper, character) && depths.depth(wrapper) == 0
                }) {
                    return self.finish(index, true);
                }
                index += 1;
                continue;
            }
            if let Some(token) = quote_token(character) {
                if Some(token) == self.wrapper_quote {
                    return self.finish(index, true);
                }
                if index > 0 && bytes[index - 1] == b'=' {
                    let stop_at_non_ascii = self.kind == TailKind::Query
                        && self.on_site
                        && self.in_value
                        && self.special_value;
                    match scan_quoted_value(
                        self.text,
                        token,
                        index + character.len_utf8(),
                        self.wrapper_quote,
                        stop_at_non_ascii,
                    ) {
                        QuotedScan::Closed(next) => {
                            index = next;
                            continue;
                        }
                        QuotedScan::WrapperClosed(at) => return self.finish(at, true),
                        QuotedScan::NonAsciiEnds(at) => return self.finish(at, false),
                        QuotedScan::Unclosed(end) => return self.finish(end, false),
                    }
                }
                if self.wrapper_quote.is_some() {
                    // All other quotes inside a wrapped URL/query belong to it.
                    index += character.len_utf8();
                    continue;
                }
                if token.kind == QuoteKind::Double {
                    return self.finish(index, false);
                }
                index += character.len_utf8();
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
                    return self.finish(index, false);
                }
            }
            index += character.len_utf8();
        }
        self.finish(bytes.len(), false)
    }
}

enum QuotedScan {
    Closed(usize),
    WrapperClosed(usize),
    NonAsciiEnds(usize),
    Unclosed(usize),
}

/// Scans a value opened by a quote directly after `=`. The closing quote must
/// have the same kind and spelling as the opener. A wrapped URL's own closing
/// quote ends the URL first. The on-site special-value exception may stop at
/// its first non-ASCII character.
fn scan_quoted_value(
    text: &str,
    opener: QuoteToken,
    after_open: usize,
    wrapper_quote: Option<QuoteToken>,
    stop_at_non_ascii: bool,
) -> QuotedScan {
    let mut index = after_open;
    while index < text.len() {
        let character = text[index..]
            .chars()
            .next()
            .expect("quoted value cursor is a character boundary");
        if let Some(token) = quote_token(character) {
            if Some(token) == wrapper_quote {
                return QuotedScan::WrapperClosed(index);
            }
            if token == opener {
                return QuotedScan::Closed(index + character.len_utf8());
            }
        } else if stop_at_non_ascii && !character.is_ascii() {
            return QuotedScan::NonAsciiEnds(index);
        }
        index += character.len_utf8();
    }
    QuotedScan::Unclosed(text.len())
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
    let mut hints = ChunkHints::new(chunk);
    let mut index = 0;
    let mut prefix = PrefixState::new();

    while index < bytes.len() {
        let character = chunk[index..]
            .chars()
            .next()
            .expect("chunk cursor is a character boundary");

        if character == '?' {
            if prefix.query_opens(&mut hints, index) {
                let wrapper_quote = prefix.wrapper_quote();
                index = Tail::schemeless(chunk, wrapper_quote)
                    .scan(&mut BracketDepths::default(), index + 1)
                    .end;
                prefix = PrefixState::new();
                continue;
            }
            prefix.push(character);
            index += 1;
            continue;
        }

        if starts_with_scheme(&bytes[index..]) && can_start_url(chunk, index) {
            let extent = scan_extent(chunk, &mut hints, index, site_base_url);
            if extent.on_site && !extent.has_credentials {
                let opener = emphasis_run_before(bytes, index);
                let classified = content_end(chunk, index, &extent, opener)
                    .and_then(|end| {
                        let content = plain_content(&chunk[index..end]);
                        Url::parse(&content).ok()
                    })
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
            prefix = PrefixState::new();
            continue;
        }

        prefix.push(character);
        index += character.len_utf8();
    }
}

fn scan_extent(chunk: &str, hints: &mut ChunkHints, start: usize, site_base_url: &Url) -> Extent {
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

    let previous = if start == 0 {
        None
    } else {
        chunk[..start].chars().next_back()
    };
    let wrapper_quote = previous.and_then(quote_token);
    let wrapper_bracket = previous.filter(|&character| matches!(character, '(' | '[' | '{'));
    let mut depths = BracketDepths::default();
    if let Some(bracket) = wrapper_bracket {
        depths.open(bracket);
    }
    let mut query_start = None;
    let mut query_punctuation_kept = false;
    let mut index = start + scheme_len;
    let mut url_is_legal = true;

    while index < bytes.len() {
        let character = chunk[index..]
            .chars()
            .next()
            .expect("extent cursor is a character boundary");

        if separator_before_scheme(bytes, index) {
            break;
        }
        if character == '?' {
            if url_query_opens(url_is_legal, hints, index) {
                query_start = Some(index);
                let tail_end =
                    Tail::query(chunk, on_site, index + 1, wrapper_quote, wrapper_bracket)
                        .scan(&mut depths, index + 1);
                index = tail_end.end;
                query_punctuation_kept =
                    tail_end.ended_at_wrapper && tail_end.kind == TailKind::Query;
            }
            break;
        }
        if character == '#' {
            index = Tail::fragment(chunk, wrapper_quote, wrapper_bracket)
                .scan(&mut depths, index + 1)
                .end;
            break;
        }
        if let Some(token) = quote_token(character) {
            if Some(token) == wrapper_quote {
                break;
            }
            if index > 0 && bytes[index - 1] == b'=' {
                match scan_quoted_value(
                    chunk,
                    token,
                    index + character.len_utf8(),
                    wrapper_quote,
                    false,
                ) {
                    QuotedScan::Closed(next) => {
                        url_is_legal = false;
                        index = next;
                        continue;
                    }
                    QuotedScan::WrapperClosed(at) => {
                        index = at;
                        break;
                    }
                    QuotedScan::NonAsciiEnds(at) => {
                        index = at;
                        break;
                    }
                    QuotedScan::Unclosed(end) => {
                        index = end;
                        break;
                    }
                }
            }
            if wrapper_quote.is_some() {
                // All other quotes inside a quote-wrapped URL belong to it.
                url_is_legal &= is_legal_url_char(character);
                index += character.len_utf8();
                if scheme_after_emphasis(bytes, index) {
                    break;
                }
                continue;
            }
            break;
        }
        if let Some(matched) = bracket_step(&mut depths, character) {
            if !matched {
                break;
            }
            if wrapper_bracket.is_some_and(|wrapper| {
                bracket_closes(wrapper, character) && depths.depth(wrapper) == 0
            }) {
                break;
            }
            url_is_legal &= is_legal_url_char(character);
            index += character.len_utf8();
            if scheme_after_emphasis(bytes, index) {
                break;
            }
            continue;
        }
        url_is_legal &= is_legal_url_char(character);
        index += character.len_utf8();
        if !is_path_char(character) && scheme_after_emphasis(bytes, index) {
            break;
        }
    }

    Extent {
        end: index,
        path_start,
        on_site,
        has_credentials,
        query_start,
        query_punctuation_kept,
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
    let keep_query_punctuation = extent.query_punctuation_kept
        && content_limit == extent.end
        && extent
            .query_start
            .is_some_and(|question| question + 1 < extent.end);
    let end = if keep_query_punctuation {
        content_limit
    } else {
        trim_candidate_end(chunk.as_bytes(), start, content_limit, opener)
    };
    (end > start).then_some(end)
}

/// Quote entities are scan-time stand-ins until here; in parsed content they
/// are ordinary quote characters.
fn plain_content(text: &str) -> Cow<'_, str> {
    if !text.contains(ENTITY_DOUBLE_QUOTE) && !text.contains(ENTITY_SINGLE_QUOTE) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.replace(ENTITY_DOUBLE_QUOTE, "\"")
            .replace(ENTITY_SINGLE_QUOTE, "'"),
    )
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

/// Drops a matched emphasis run (same or mirrored order) before trimming
/// sentence punctuation. A trailing `_` or `~` without an opener stays part of
/// the URL.
fn trim_candidate_end(bytes: &[u8], start: usize, mut end: usize, opener: &[u8]) -> usize {
    loop {
        let before = end;
        if !opener.is_empty() && end >= start + opener.len() {
            let suffix = &bytes[end - opener.len()..end];
            if suffix == opener || suffix.iter().rev().eq(opener.iter()) {
                end -= opener.len();
            }
        }
        while end > start && b".,;:!?*".contains(&bytes[end - 1]) {
            end -= 1;
        }
        if end == before {
            break;
        }
    }
    end
}

/// Restores HTML entities and the JSON `\u0026` escape that matter to URL
/// boundaries. Quote entities become scan-time tokens; `&nbsp;` and numeric
/// 160 become spaces. Unknown entities stay literal.
fn decode_input(input: &str) -> Cow<'_, str> {
    if !input.contains('&') && !input.contains("\\u0026") {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'&' {
            if let Some((length, character)) = decode_entity_at(bytes, index) {
                output.push_str(&input[copied..index]);
                output.push(character);
                index += length;
                copied = index;
                continue;
            }
        } else if bytes[index] == b'\\' && bytes[index..].starts_with(b"\\u0026") {
            output.push_str(&input[copied..index]);
            output.push('&');
            index += 6;
            copied = index;
            continue;
        }
        index += 1;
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
        (b"&quot;".as_slice(), ENTITY_DOUBLE_QUOTE),
        (b"&apos;".as_slice(), ENTITY_SINGLE_QUOTE),
        (b"&nbsp;".as_slice(), ' '),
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
    let decoded = [
        (34, ENTITY_DOUBLE_QUOTE),
        (38, '&'),
        (39, ENTITY_SINGLE_QUOTE),
        (60, '<'),
        (62, '>'),
        (160, ' '),
    ]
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
