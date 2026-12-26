use std::borrow::Cow;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use url::Url;

/// Largest integer that is exactly representable as a JavaScript number.
pub(crate) const MAX_ARTICLE_ID: u64 = 9_007_199_254_740_991;

/// A control byte used to mark an HTML `&quot;` entity: unlike a raw `"`, an
/// entity always ends a URL (even directly after `=` in a foreign query).
const QUOTE_ENTITY_BOUNDARY: char = '\u{1f}';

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
    let text: &str = &decoded;
    let bytes = text.as_bytes();
    let mut articles = Vec::new();
    let mut listings = Vec::new();
    let mut seen_listings = HashSet::new();
    let mut cursor = 0;
    let mut fed = 0;
    let mut token = TokenContext::default();

    while cursor < bytes.len() {
        let Some(start) = find_next_scheme(bytes, cursor) else {
            break;
        };
        token.advance(text, bytes, fed, start);
        fed = start;
        if !is_plausible_start(bytes, start, &token) {
            cursor = start + 1;
            continue;
        }
        let opener = emphasis_run_before(bytes, start);
        let scan = scan_candidate(text, bytes, start, site_base_url);
        let trimmed_end = trim_candidate_end(bytes, start, scan.end, opener);
        if scan.on_site && !scan.has_credentials && trimmed_end > start {
            if let Ok(url) = Url::parse(&text[start..trimmed_end]) {
                if url.origin() == site_base_url.origin()
                    && url.username().is_empty()
                    && url.password().is_none()
                {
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
        }
        cursor = scan.end.max(start + 1);
        // The candidate was consumed to its end (or rejected as an unusable
        // URL), so text from before it must not make a later scheme look like
        // part of the same schemeless outer query.
        token.reset();
        fed = cursor;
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

fn scheme_length(bytes: &[u8]) -> Option<usize> {
    if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        Some(8)
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        Some(7)
    } else {
        None
    }
}

fn starts_with_scheme(bytes: &[u8]) -> bool {
    scheme_length(bytes).is_some()
}

/// Forward-only token state recorded as the scan passes over the text.
///
/// The previous implementation looked back up to 512 bytes for a token
/// boundary, which could split a multi-byte character and could forget an
/// outer query longer than that window. Recording the boundary and query
/// state while scanning forward handles any length in linear time and never
/// slices back into a character.
#[derive(Default)]
struct TokenContext {
    /// Whether the current token has seen a URL-like character (`.`, `/`, `:`).
    saw_url_char: bool,
    /// Whether the most recent `?` in the current token had a URL-like prefix.
    inside_outer_query: bool,
}

impl TokenContext {
    fn reset(&mut self) {
        self.saw_url_char = false;
        self.inside_outer_query = false;
    }

    /// Advances token state over `text[from..to]`; both indices must be UTF-8
    /// character boundaries and only move forward.
    fn advance(&mut self, text: &str, bytes: &[u8], from: usize, to: usize) {
        let mut index = from;
        while index < to {
            let byte = bytes[index];
            if byte >= 0x80 {
                let character = text[index..]
                    .chars()
                    .next()
                    .expect("forward scan indices are UTF-8 boundaries");
                index += character.len_utf8();
                if character.is_whitespace() {
                    self.reset();
                }
                continue;
            }
            if is_token_boundary_byte(byte) {
                self.reset();
                index += 1;
                continue;
            }
            if matches!(byte, b',' | b';') && starts_with_scheme(&bytes[index + 1..]) {
                self.reset();
                index += 1;
                continue;
            }
            match byte {
                b'?' => self.inside_outer_query = self.saw_url_char,
                b'.' | b'/' | b':' => self.saw_url_char = true,
                _ => {}
            }
            index += 1;
        }
    }

    fn is_inside_outer_query(&self) -> bool {
        self.inside_outer_query
    }
}

fn is_token_boundary_byte(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || byte < 0x20
        || byte == 0x7f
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
        )
}

/// Rejects a scheme that is only part of a longer word, or a site URL embedded
/// in a schemeless outer query such as `evil.test/?next=https://...`.
fn is_plausible_start(bytes: &[u8], start: usize, token: &TokenContext) -> bool {
    if start == 0 {
        return true;
    }
    let previous = bytes[start - 1];
    if previous.is_ascii_alphanumeric() || matches!(previous, b'+' | b'-') {
        return false;
    }
    !token.is_inside_outer_query()
}

/// Returns the contiguous emphasis run (`_`, `*`, `~`) directly before the
/// scheme. A matching run at the candidate's end is trimmed later.
fn emphasis_run_before(bytes: &[u8], start: usize) -> &[u8] {
    let mut run_start = start;
    while run_start > 0 && matches!(bytes[run_start - 1], b'_' | b'*' | b'~') {
        run_start -= 1;
    }
    &bytes[run_start..start]
}

struct CandidateScan {
    end: usize,
    on_site: bool,
    has_credentials: bool,
}

#[derive(Clone, Copy)]
enum Region {
    Path,
    Query,
    Fragment,
}

#[derive(Default)]
struct BracketDepths {
    parens: usize,
    brackets: usize,
    braces: usize,
}

impl BracketDepths {
    fn open(&mut self, byte: u8) {
        match byte {
            b'(' => self.parens += 1,
            b'[' => self.brackets += 1,
            b'{' => self.braces += 1,
            _ => {}
        }
    }

    fn close(&mut self, byte: u8) -> bool {
        match byte {
            b')' if self.parens > 0 => {
                self.parens -= 1;
                true
            }
            b']' if self.brackets > 0 => {
                self.brackets -= 1;
                true
            }
            b'}' if self.braces > 0 => {
                self.braces -= 1;
                true
            }
            _ => false,
        }
    }
}

/// Tracks whether the current query value belongs to `articleId`, `page` or
/// `type` for an on-site URL. Only those values end at non-ASCII text.
struct QueryTracker {
    on_site: bool,
    key: [u8; 9],
    key_len: usize,
    in_value: bool,
    special_value: bool,
}

impl QueryTracker {
    fn new(on_site: bool) -> Self {
        Self {
            on_site,
            key: [0; 9],
            key_len: 0,
            in_value: false,
            special_value: false,
        }
    }

    fn note_ampersand(&mut self) {
        self.key_len = 0;
        self.in_value = false;
        self.special_value = false;
    }

    fn note_equals(&mut self) {
        if !self.in_value {
            self.in_value = true;
            let key = &self.key[..self.key_len.min(self.key.len())];
            self.special_value =
                self.on_site && (key == b"articleId" || key == b"page" || key == b"type");
        }
    }

    fn note_key_byte(&mut self, byte: u8) {
        if self.in_value {
            return;
        }
        if self.key_len < self.key.len() {
            self.key[self.key_len] = byte;
            self.key_len += 1;
        } else {
            self.key_len = self.key.len() + 1;
        }
    }

    fn non_ascii_ends(&self) -> bool {
        self.on_site && self.in_value && self.special_value
    }
}

/// Scans the authority first, stopping at the same boundary characters as the
/// candidate scan. This keeps hostile inputs such as repeated `https://[ `
/// linear instead of scanning to the end of the input for every candidate.
fn scan_authority_end(text: &str, bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    let mut depths = BracketDepths::default();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte >= 0x80 {
            let character = text[index..].chars().next().expect("valid UTF-8");
            if character.is_whitespace() {
                break;
            }
            index += character.len_utf8();
            continue;
        }
        if matches!(byte, b'/' | b'?' | b'#')
            || byte.is_ascii_whitespace()
            || byte < 0x20
            || byte == 0x7f
        {
            break;
        }
        if matches!(byte, b'<' | b'>' | b'"' | b'`' | b'|' | b'^' | b'\\') {
            break;
        }
        if matches!(byte, b',' | b';') && starts_with_scheme(&bytes[index + 1..]) {
            break;
        }
        match byte {
            b'(' | b'[' | b'{' => {
                depths.open(byte);
                index += 1;
            }
            b')' | b']' | b'}' => {
                if depths.close(byte) {
                    index += 1;
                } else {
                    break;
                }
            }
            _ => index += 1,
        }
    }
    index
}

fn authority_origin_is_site(
    text: &str,
    candidate_start: usize,
    authority_end: usize,
    site_base_url: &Url,
) -> bool {
    let authority = &text[candidate_start..authority_end];
    let Some(scheme_len) = scheme_length(authority.as_bytes()) else {
        return false;
    };
    let scheme = &authority[..scheme_len - 3];
    if !scheme.eq_ignore_ascii_case(site_base_url.scheme()) {
        return false;
    }
    let host_port = &authority[scheme_len..];
    if host_port.starts_with('[') && !host_port.contains(']') {
        return false;
    }
    if !host_port.is_empty()
        && !host_port.contains('@')
        && host_port.is_ascii()
        && !host_port.starts_with('[')
    {
        let (host, port) = match host_port.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, Some(port)),
            Some(_) => return false,
            None => (host_port, None),
        };
        let port_matches = match port {
            Some("") => false,
            Some(port) => port
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| port.parse::<u16>().ok())
                .flatten()
                .is_some_and(|port| Some(port) == site_base_url.port_or_known_default()),
            None => default_port(scheme) == site_base_url.port_or_known_default(),
        };
        if !port_matches || host.is_empty() {
            return false;
        }
        return site_base_url
            .host_str()
            .is_some_and(|base_host| host.eq_ignore_ascii_case(base_host));
    }

    let mut authority_url = String::with_capacity(authority_end - candidate_start + 1);
    authority_url.push_str(&text[candidate_start..authority_end]);
    authority_url.push('/');
    Url::parse(&authority_url)
        .map(|url| url.origin() == site_base_url.origin())
        .unwrap_or(false)
}

fn default_port(scheme: &str) -> Option<u16> {
    if scheme.eq_ignore_ascii_case("http") {
        Some(80)
    } else if scheme.eq_ignore_ascii_case("https") {
        Some(443)
    } else {
        None
    }
}

/// Scans one URL candidate in a single forward pass. The same boundary rules
/// apply whether or not the URL is on the configured origin; only the query
/// special-value and foreign-quote exceptions depend on the origin.
fn scan_candidate(text: &str, bytes: &[u8], start: usize, site_base_url: &Url) -> CandidateScan {
    let scheme_len = scheme_length(&bytes[start..]).expect("candidate starts with a scheme");
    let authority_start = start + scheme_len;
    let authority_end = scan_authority_end(text, bytes, authority_start);
    let authority = &text[authority_start..authority_end];
    let has_credentials = authority.contains('@');
    let on_site = authority_origin_is_site(text, start, authority_end, site_base_url);
    let opened_by_single_quote = start > 0 && bytes[start - 1] == b'\'';

    let mut index = authority_end;
    let mut region = Region::Path;
    let mut depths = BracketDepths::default();
    let mut query = QueryTracker::new(on_site);
    match bytes.get(index).copied() {
        None => {
            return CandidateScan {
                end: index,
                on_site,
                has_credentials,
            };
        }
        Some(b'/') => index += 1,
        Some(b'?') => {
            region = Region::Query;
            index += 1;
        }
        Some(b'#') => {
            region = Region::Fragment;
            index += 1;
        }
        Some(_) => {
            return CandidateScan {
                end: index,
                on_site,
                has_credentials,
            };
        }
    }

    while index < bytes.len() {
        let byte = bytes[index];
        if byte >= 0x80 {
            let character = text[index..].chars().next().expect("valid UTF-8");
            if character.is_whitespace() {
                break;
            }
            match region {
                Region::Path => break,
                Region::Query => {
                    if query.non_ascii_ends() {
                        break;
                    }
                }
                Region::Fragment => {}
            }
            index += character.len_utf8();
            continue;
        }
        if byte.is_ascii_whitespace() || byte < 0x20 || byte == 0x7f {
            break;
        }
        if matches!(byte, b'<' | b'>' | b'`' | b'|' | b'^' | b'\\') {
            break;
        }
        if matches!(byte, b',' | b';') && starts_with_scheme(&bytes[index + 1..]) {
            break;
        }
        match region {
            Region::Path => match byte {
                b'?' => {
                    region = Region::Query;
                    query = QueryTracker::new(on_site);
                    index += 1;
                }
                b'#' => {
                    region = Region::Fragment;
                    index += 1;
                }
                b'(' | b')' | b'[' | b']' | b'{' | b'}' => break,
                b'\'' | b'"' => break,
                _ => index += 1,
            },
            Region::Query => match byte {
                b'#' => {
                    region = Region::Fragment;
                    index += 1;
                }
                b'"' => {
                    // A double quote directly after `=` in a foreign URL's query
                    // is part of the value, so the embedded URL stays consumed.
                    if !on_site && index > 0 && bytes[index - 1] == b'=' {
                        index += 1;
                    } else {
                        break;
                    }
                }
                b'\'' => {
                    if opened_by_single_quote {
                        break;
                    }
                    query.note_key_byte(byte);
                    index += 1;
                }
                b'(' | b'[' | b'{' => {
                    depths.open(byte);
                    index += 1;
                }
                b')' | b']' | b'}' => {
                    if depths.close(byte) {
                        index += 1;
                    } else {
                        break;
                    }
                }
                b'&' => {
                    query.note_ampersand();
                    index += 1;
                }
                b'=' => {
                    query.note_equals();
                    index += 1;
                }
                _ => {
                    query.note_key_byte(byte);
                    index += 1;
                }
            },
            Region::Fragment => match byte {
                b'"' => break,
                b'\'' => {
                    if opened_by_single_quote {
                        break;
                    }
                    index += 1;
                }
                b'(' | b'[' | b'{' => {
                    depths.open(byte);
                    index += 1;
                }
                b')' | b']' | b'}' => {
                    if depths.close(byte) {
                        index += 1;
                    } else {
                        break;
                    }
                }
                _ => index += 1,
            },
        }
    }

    CandidateScan {
        end: index,
        on_site,
        has_credentials,
    }
}

/// Restores HTML ampersands and turns the boundary entities `&lt;`, `&gt;` and
/// `&quot;` into their boundary characters (an entity-quote uses a control byte
/// so it always ends a URL, even where a raw `"` has the foreign-query exception).
fn decode_html_entities(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'&' {
            let start = index;
            while index < bytes.len() && bytes[index] != b'&' {
                index += 1;
            }
            output.push_str(&input[start..index]);
            continue;
        }
        match decode_entity_at(bytes, index) {
            Some((length, character)) => {
                output.push(character);
                index += length;
            }
            None => {
                output.push('&');
                index += 1;
            }
        }
    }
    Cow::Owned(output)
}

fn decode_entity_at(bytes: &[u8], start: usize) -> Option<(usize, char)> {
    let rest = &bytes[start..];
    for (entity, decoded) in [
        (b"&amp;".as_slice(), '&'),
        (b"&lt;".as_slice(), '<'),
        (b"&gt;".as_slice(), '>'),
        (b"&quot;".as_slice(), QUOTE_ENTITY_BOUNDARY),
    ] {
        if rest.len() >= entity.len() && rest[..entity.len()].eq_ignore_ascii_case(entity) {
            return Some((entity.len(), decoded));
        }
    }
    if rest.len() >= 3 && rest[0] == b'&' && rest[1] == b'#' {
        let mut cursor = 2;
        let hex = cursor < rest.len() && matches!(rest[cursor], b'x' | b'X');
        if hex {
            cursor += 1;
        }
        let digits_start = cursor;
        while cursor < rest.len()
            && cursor - digits_start < 8
            && if hex {
                rest[cursor].is_ascii_hexdigit()
            } else {
                rest[cursor].is_ascii_digit()
            }
        {
            cursor += 1;
        }
        if cursor > digits_start && cursor < rest.len() && rest[cursor] == b';' {
            let digits = std::str::from_utf8(&rest[digits_start..cursor]).ok()?;
            let code = u32::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
            let decoded = match code {
                38 => Some('&'),
                60 => Some('<'),
                62 => Some('>'),
                34 => Some(QUOTE_ENTITY_BOUNDARY),
                _ => None,
            };
            if let Some(decoded) = decoded {
                return Some((cursor + 1, decoded));
            }
        }
    }
    None
}

/// Drops sentence punctuation that trails a URL and a matched emphasis run.
/// A trailing `_` or `~` without an opener stays part of the URL.
fn trim_candidate_end(bytes: &[u8], start: usize, mut end: usize, opener: &[u8]) -> usize {
    loop {
        let before = end;
        while end > start
            && matches!(
                bytes[end - 1],
                b'.' | b',' | b';' | b':' | b'!' | b'?' | b'*'
            )
        {
            end -= 1;
        }
        if !opener.is_empty()
            && end >= start + opener.len()
            && &bytes[end - opener.len()..end] == opener
        {
            end -= opener.len();
        }
        if end == before {
            break;
        }
    }
    end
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
    fn has_identifier(rest: &str) -> bool {
        rest.split('/')
            .next()
            .is_some_and(|segment| !segment.is_empty())
    }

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
