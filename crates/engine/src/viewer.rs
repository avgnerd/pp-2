//! viewer 문서의 Next.js Flight 스트림에서 요청한 **Article** 의
//! **Slide Sequence** 를 읽는다.
//!
//! 단계는 네 가지다.
//!
//! 1. 문서 순서대로 모든 `<script>` 에서 `self.__next_f.push(...)` 호출의
//!    인자를 읽는다. 한 스크립트에 여러 번 있어도 된다. 문자열·주석·템플릿
//!    리터럴 안의 decoy 는 무시한다.
//! 2. 봉투 `1`(텍스트)은 UTF-8 바이트로, `3`(base64)은 원시 바이트로 **하나의
//!    버퍼**에 이어 붙인다. `0`(시작)과 `2`(폼 상태)는 본문이 아니다.
//! 3. 버퍼를 React 행 상태 기계로 나누고 참조를 푼다. 자세한 기준 버전은
//!    [`flight`] 모듈이 설명한다.
//! 4. `articleId` 가 요청한 값인 객체의 `slides` 를 찾아 절대 `http(s)` URL 로
//!    검증한다. 같은 객체를 가리키는 참조가 여러 개여도 한 번만 세고, 서로
//!    다른 객체가 둘 이상이면 모호하다.
//!
//! 봉투 형식은 Next.js canary `d026d93fbaab6b54ac344f7a87219233194f5bd7`
//! (`v16.6.0-canary.36`)의 `packages/next/src/server/app-render/use-flight-response.tsx`
//! 에서 확인했다. 그 파일의 `FlightSegment` 는 `0..=3` 네 종류만 정의한다.
//! 모르는 종류(4 이상 등)는 조용히 건너뛰지 않고 `SiteLayoutError` 로 거절한다.
//! 그런 봉투가 앞으로 본문 조각을 나를 수도 있는데, 모르는 조각을 버리고
//! 성공하면 **Slide Sequence** 의 일부만 읽고 성공으로 끝나는 결과가 되기
//! 때문이다. 알려진 봉투의 payload 형식이 틀리거나 base64 가 깨져도 같은
//! 이유로 실패한다.
//!
//! React 행 프레이밍 기준은 `ReactFlightClient.js` v19.3.1 (commit
//! `61aa00df822d0eb76d0362eb8b6fdd3527693efe`)이다. `T` 행 길이는 문자 수가
//! 아니라 UTF-8 바이트 수이며, `T`·바이너리 태그 행 뒤에는 줄바꿈이 없다.

mod flight;

use base64::Engine as _;
use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

use crate::error::SiteLayoutError;

/// JavaScript 템플릿 리터럴 안의 `${...}` 중첩 한도. 스크립트 스캐너가
/// 악의적으로 깊은 입력에서 스택을 넘지 않게 한다.
const MAX_JS_TEMPLATE_NESTING: usize = 64;

/// 봉투에서 꺼낸 Flight 본문 바이트 조각.
///
/// 봉투 `1` 은 텍스트를 UTF-8 바이트로, 봉투 `3` 은 base64 를 디코딩한 원시
/// 바이트로 만든다. 두 조각을 문서 순서대로 이어 붙여야 행이 복원된다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FlightEnvelope {
    bytes: Vec<u8>,
}

fn layout_error(detail: impl Into<String>) -> SiteLayoutError {
    SiteLayoutError::new(format!(
        "The Slide Sequence could not be decoded from the viewer Flight payload: {}",
        detail.into()
    ))
}

pub(crate) fn parse_slide_sequence(
    html: &str,
    article_id: u64,
) -> Result<Vec<Url>, SiteLayoutError> {
    let envelopes = extract_flight_envelopes(html)?;
    decode_envelopes(&envelopes, article_id)
}

fn extract_flight_envelopes(html: &str) -> Result<Vec<FlightEnvelope>, SiteLayoutError> {
    let document = Html::parse_document(html);
    let script_selector = Selector::parse("script").expect("static script selector");
    let mut envelopes = Vec::new();
    for script in document.select(&script_selector) {
        let source = script.text().collect::<String>();
        if !source.contains("__next_f") {
            continue;
        }
        for argument in flight_push_arguments(&source)? {
            if let Some(envelope) = decode_push_argument(argument)? {
                envelopes.push(envelope);
            }
        }
    }
    Ok(envelopes)
}

/// 하나의 `self.__next_f.push(...)` 인자를 해석한다.
///
/// `Ok(None)` 은 Flight 본문이 아닌 봉투 `0`·`2` 이다.
fn decode_push_argument(argument: &str) -> Result<Option<FlightEnvelope>, SiteLayoutError> {
    let value = serde_json::from_str::<Value>(argument).map_err(|error| {
        layout_error(format!(
            "a Next.js Flight push argument was not valid JSON: {error}"
        ))
    })?;
    let Some(items) = value.as_array() else {
        return Err(layout_error(
            "a Next.js Flight push argument was not an array",
        ));
    };
    let Some(kind) = items.first().and_then(Value::as_u64) else {
        return Err(layout_error(
            "a Next.js Flight push argument did not start with an integer envelope kind",
        ));
    };
    match kind {
        0 | 2 => Ok(None),
        1 => {
            let Some(text) = items.get(1).and_then(Value::as_str) else {
                return Err(layout_error(
                    "a Next.js Flight text envelope did not carry a string payload",
                ));
            };
            Ok(Some(FlightEnvelope {
                bytes: text.as_bytes().to_vec(),
            }))
        }
        3 => {
            let Some(encoded) = items.get(1).and_then(Value::as_str) else {
                return Err(layout_error(
                    "a Next.js Flight binary envelope did not carry a base64 string payload",
                ));
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| {
                    layout_error(format!(
                        "a Next.js Flight binary envelope was not valid base64: {error}"
                    ))
                })?;
            Ok(Some(FlightEnvelope { bytes }))
        }
        other => Err(layout_error(format!(
            "unknown Next.js Flight envelope kind {other}; refusing to skip a chunk that might carry part of the Slide Sequence"
        ))),
    }
}

fn join_envelopes(envelopes: &[FlightEnvelope]) -> Vec<u8> {
    let total = envelopes.iter().map(|envelope| envelope.bytes.len()).sum();
    let mut buffer = Vec::with_capacity(total);
    for envelope in envelopes {
        buffer.extend_from_slice(&envelope.bytes);
    }
    buffer
}

fn decode_envelopes(
    envelopes: &[FlightEnvelope],
    article_id: u64,
) -> Result<Vec<Url>, SiteLayoutError> {
    let buffer = join_envelopes(envelopes);
    if buffer.is_empty() {
        let message = if envelopes.is_empty() {
            "Viewer document did not contain a Flight payload, so the Slide Sequence could not be found"
        } else {
            "The viewer Flight payload was empty, so the Slide Sequence could not be found"
        };
        return Err(SiteLayoutError::new(message));
    }
    let sources = flight::decode_slide_sources(&buffer, article_id)?;
    slide_urls_from_sources(&sources, article_id)
}

fn slide_urls_from_sources(
    sources: &[String],
    article_id: u64,
) -> Result<Vec<Url>, SiteLayoutError> {
    let mut urls = Vec::with_capacity(sources.len());
    for (index, src) in sources.iter().enumerate() {
        let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let url = Url::parse(src).map_err(|error| {
            SiteLayoutError::for_slide(
                position,
                format!(
                    "Slide Sequence entry {position} for Article {article_id} is not an absolute URL ({src:?}): {error}"
                ),
            )
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SiteLayoutError::for_slide(
                position,
                format!(
                    "Slide Sequence entry {position} for Article {article_id} uses an unsupported URL scheme: {src:?}"
                ),
            ));
        }
        urls.push(url);
    }
    Ok(urls)
}

/// JavaScript 소스의 문자열·주석·템플릿 리터럴을 건너뛰며
/// `self.__next_f.push(...)` 인자 슬라이스를 문서 순서대로 뽑는다.
fn flight_push_arguments(source: &str) -> Result<Vec<&str>, SiteLayoutError> {
    let bytes = source.as_bytes();
    let mut arguments = Vec::new();
    let mut position = 0usize;
    let mut previous_significant: Option<u8> = None;
    while position < bytes.len() {
        let mut trivia = JsCursor::new(bytes, position);
        trivia.skip_trivia()?;
        position = trivia.position;
        if position >= bytes.len() {
            break;
        }
        match bytes[position] {
            b'"' | b'\'' => {
                position = skip_js_string(bytes, position)?;
                previous_significant = Some(b')');
                continue;
            }
            b'`' => {
                position = skip_js_template(bytes, position)?;
                previous_significant = Some(b')');
                continue;
            }
            b'/' if regex_can_start(bytes, position, previous_significant) => {
                position = skip_js_regex(bytes, position)?;
                previous_significant = Some(b')');
                continue;
            }
            b's' => {
                if let Some(open_paren) = match_direct_push(bytes, position)? {
                    let close_paren = find_matching_paren(bytes, open_paren)?;
                    arguments.push(&source[open_paren + 1..close_paren]);
                    position = close_paren + 1;
                    previous_significant = Some(b')');
                    continue;
                }
            }
            b'(' => {
                if let Some(open_paren) = match_bootstrap_push(bytes, position)? {
                    let close_paren = find_matching_paren(bytes, open_paren)?;
                    arguments.push(&source[open_paren + 1..close_paren]);
                    position = close_paren + 1;
                    previous_significant = Some(b')');
                    continue;
                }
            }
            _ => {}
        }
        previous_significant = Some(bytes[position]);
        position += utf8_char_width(bytes[position]);
    }
    Ok(arguments)
}

fn regex_can_start(bytes: &[u8], position: usize, previous: Option<u8>) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    if matches!(
        previous,
        b'(' | b'['
            | b'{'
            | b'}'
            | b','
            | b';'
            | b':'
            | b'='
            | b'!'
            | b'?'
            | b'&'
            | b'|'
            | b'+'
            | b'-'
            | b'*'
            | b'%'
            | b'^'
            | b'~'
            | b'<'
            | b'>'
    ) {
        return true;
    }
    if !is_ident_continue(previous) {
        return false;
    }
    let mut start = position;
    while start > 0 && bytes[start - 1].is_ascii_whitespace() {
        start -= 1;
    }
    let end = start;
    while start > 0 && is_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    matches!(
        &bytes[start..end],
        b"return"
            | b"throw"
            | b"case"
            | b"delete"
            | b"void"
            | b"typeof"
            | b"instanceof"
            | b"in"
            | b"of"
            | b"new"
            | b"yield"
            | b"await"
            | b"else"
            | b"do"
    )
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

fn utf8_char_width(byte: u8) -> usize {
    if byte < 0x80 {
        1
    } else if byte >> 5 == 0b110 {
        2
    } else if byte >> 4 == 0b1110 {
        3
    } else if byte >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

struct JsCursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> JsCursor<'a> {
    fn new(bytes: &'a [u8], position: usize) -> Self {
        Self { bytes, position }
    }

    fn skip_trivia(&mut self) -> Result<(), SiteLayoutError> {
        loop {
            while self
                .bytes
                .get(self.position)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.position += 1;
            }
            if self.bytes[self.position..].starts_with(b"//") {
                self.position += 2;
                while let Some(&byte) = self.bytes.get(self.position) {
                    self.position += 1;
                    if byte == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if self.bytes[self.position..].starts_with(b"/*") {
                let Some(end) = self.bytes[self.position + 2..]
                    .windows(2)
                    .position(|window| window == b"*/")
                else {
                    return Err(layout_error(
                        "an unterminated block comment appeared in a Flight script",
                    ));
                };
                self.position += 2 + end + 2;
                continue;
            }
            return Ok(());
        }
    }

    fn consume_byte(&mut self, expected: u8) -> Result<bool, SiteLayoutError> {
        self.skip_trivia()?;
        if self.bytes.get(self.position) == Some(&expected) {
            self.position += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn consume_ident(&mut self, expected: &str) -> Result<bool, SiteLayoutError> {
        self.skip_trivia()?;
        if !self.bytes[self.position..].starts_with(expected.as_bytes()) {
            return Ok(false);
        }
        let next = self.position + expected.len();
        if self
            .bytes
            .get(next)
            .is_some_and(|byte| is_ident_continue(*byte))
        {
            return Ok(false);
        }
        self.position = next;
        Ok(true)
    }
}

/// `self.__next_f.push(` 형태를 찾아 인자 목록의 `(` 위치를 돌려준다.
fn match_direct_push(bytes: &[u8], start: usize) -> Result<Option<usize>, SiteLayoutError> {
    if start > 0
        && bytes
            .get(start - 1)
            .is_some_and(|byte| is_ident_continue(*byte) || *byte == b'.')
    {
        return Ok(None);
    }
    let mut cursor = JsCursor::new(bytes, start);
    if !cursor.consume_ident("self")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'.')? {
        return Ok(None);
    }
    if !cursor.consume_ident("__next_f")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'.')? {
        return Ok(None);
    }
    if !cursor.consume_ident("push")? {
        return Ok(None);
    }
    cursor.skip_trivia()?;
    if bytes.get(cursor.position) == Some(&b'(') {
        Ok(Some(cursor.position))
    } else if cursor.position >= bytes.len() {
        Err(layout_error(
            "a `self.__next_f.push` mention was truncated before its call",
        ))
    } else {
        Ok(None)
    }
}

/// Next.js 초기 스크립트의
/// `(self.__next_f=self.__next_f||[]).push(` 형태를 찾는다.
fn match_bootstrap_push(bytes: &[u8], start: usize) -> Result<Option<usize>, SiteLayoutError> {
    if bytes.get(start) != Some(&b'(') {
        return Ok(None);
    }
    let mut cursor = JsCursor::new(bytes, start);
    if !cursor.consume_byte(b'(')? {
        return Ok(None);
    }
    if !cursor.consume_ident("self")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'.')? {
        return Ok(None);
    }
    if !cursor.consume_ident("__next_f")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'=')? {
        return Ok(None);
    }
    if !cursor.consume_ident("self")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'.')? {
        return Ok(None);
    }
    if !cursor.consume_ident("__next_f")? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'|')? || !cursor.consume_byte(b'|')? {
        return Ok(None);
    }
    if !cursor.consume_byte(b'[')? || !cursor.consume_byte(b']')? {
        return Ok(None);
    }
    if !cursor.consume_byte(b')')? || !cursor.consume_byte(b'.')? {
        return Ok(None);
    }
    if !cursor.consume_ident("push")? {
        return Ok(None);
    }
    cursor.skip_trivia()?;
    if bytes.get(cursor.position) == Some(&b'(') {
        Ok(Some(cursor.position))
    } else if cursor.position >= bytes.len() {
        Err(layout_error(
            "a Next.js Flight bootstrap push was truncated before its call",
        ))
    } else {
        Ok(None)
    }
}

fn skip_js_string(bytes: &[u8], start: usize) -> Result<usize, SiteLayoutError> {
    let quote = bytes[start];
    let mut position = start + 1;
    while position < bytes.len() {
        let byte = bytes[position];
        if byte == b'\\' {
            position += 1;
            if position < bytes.len() {
                position += utf8_char_width(bytes[position]);
            }
            continue;
        }
        if byte == quote {
            return Ok(position + 1);
        }
        if byte == b'\n' || byte == b'\r' {
            return Err(layout_error(
                "an unterminated JavaScript string appeared in a Flight script",
            ));
        }
        position += utf8_char_width(byte);
    }
    Err(layout_error(
        "an unterminated JavaScript string appeared in a Flight script",
    ))
}

fn skip_js_regex(bytes: &[u8], start: usize) -> Result<usize, SiteLayoutError> {
    let mut position = start + 1;
    let mut in_class = false;
    while position < bytes.len() {
        let byte = bytes[position];
        if byte == b'\\' {
            position += 1;
            if position < bytes.len() {
                position += utf8_char_width(bytes[position]);
            }
            continue;
        }
        match byte {
            b'[' => {
                in_class = true;
                position += 1;
            }
            b']' => {
                in_class = false;
                position += 1;
            }
            b'/' if !in_class => {
                position += 1;
                while position < bytes.len() && bytes[position].is_ascii_alphabetic() {
                    position += 1;
                }
                return Ok(position);
            }
            b'\n' | b'\r' => {
                return Err(layout_error(
                    "an unterminated JavaScript regular expression appeared in a Flight script",
                ));
            }
            _ => position += utf8_char_width(byte),
        }
    }
    Err(layout_error(
        "an unterminated JavaScript regular expression appeared in a Flight script",
    ))
}

fn skip_js_template(bytes: &[u8], start: usize) -> Result<usize, SiteLayoutError> {
    skip_js_template_at(bytes, start, 0)
}

fn skip_js_template_at(
    bytes: &[u8],
    start: usize,
    nesting: usize,
) -> Result<usize, SiteLayoutError> {
    if nesting >= MAX_JS_TEMPLATE_NESTING {
        return Err(layout_error(
            "JavaScript template literals were nested too deeply in a Flight script",
        ));
    }
    let mut position = start + 1;
    while position < bytes.len() {
        let byte = bytes[position];
        if byte == b'\\' {
            position += 1;
            if position < bytes.len() {
                position += utf8_char_width(bytes[position]);
            }
            continue;
        }
        if byte == b'`' {
            return Ok(position + 1);
        }
        if byte == b'$' && bytes.get(position + 1) == Some(&b'{') {
            position = skip_template_expression(bytes, position + 2, nesting + 1)?;
            continue;
        }
        position += utf8_char_width(byte);
    }
    Err(layout_error(
        "an unterminated JavaScript template literal appeared in a Flight script",
    ))
}

fn skip_template_expression(
    bytes: &[u8],
    start: usize,
    nesting: usize,
) -> Result<usize, SiteLayoutError> {
    let mut depth = 1usize;
    let mut position = start;
    while position < bytes.len() {
        match bytes[position] {
            b'"' | b'\'' => position = skip_js_string(bytes, position)?,
            b'`' => position = skip_js_template_at(bytes, position, nesting)?,
            b'/' if matches!(bytes.get(position + 1), Some(b'/') | Some(b'*')) => {
                let mut cursor = JsCursor::new(bytes, position);
                cursor.skip_trivia()?;
                position = cursor.position;
            }
            b'{' => {
                depth += 1;
                position += 1;
            }
            b'}' => {
                depth -= 1;
                position += 1;
                if depth == 0 {
                    return Ok(position);
                }
            }
            _ => position += utf8_char_width(bytes[position]),
        }
    }
    Err(layout_error(
        "an unterminated JavaScript template expression appeared in a Flight script",
    ))
}

/// 인자 목록을 여는 `(` 에서 시작해 짝이 맞는 `)` 위치를 찾는다.
fn find_matching_paren(bytes: &[u8], open_paren: usize) -> Result<usize, SiteLayoutError> {
    let mut depth = 1usize;
    let mut position = open_paren + 1;
    while position < bytes.len() {
        match bytes[position] {
            b'"' | b'\'' => position = skip_js_string(bytes, position)?,
            b'`' => position = skip_js_template(bytes, position)?,
            b'/' if matches!(bytes.get(position + 1), Some(b'/') | Some(b'*')) => {
                let mut cursor = JsCursor::new(bytes, position);
                cursor.skip_trivia()?;
                position = cursor.position;
            }
            b'(' => {
                depth += 1;
                position += 1;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(position);
                }
                position += 1;
            }
            _ => position += utf8_char_width(bytes[position]),
        }
    }
    Err(layout_error(
        "a Next.js Flight push call was truncated before its closing parenthesis",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../fixtures/hentaipaw/viewer.html");
    const FIXTURE_ARTICLE_ID: u64 = 9_000_001;
    const FIXTURE_SLIDES: [&str; 7] = [
        "https://cdn.imagedeliveries.com/9000001/a74a9fe051a5531d93fb5e9c44f0592466ea88cc/1.webp",
        "https://cdn.imagedeliveries.com/9000001/0da474d6ab1adda2fffa629db0b933475a41d8e3/2.webp",
        "https://cdn.imagedeliveries.com/9000001/4e02f0e25b7a0636f89fda3077feb90fdfa191a4/3.webp",
        "https://cdn.imagedeliveries.com/9000001/15c1501264347fbc446c07d6fdc70ba5e528e558/4.webp",
        "https://cdn.imagedeliveries.com/9000001/f104c7d2f6344f17c5df40c3511de5b332a5baee/5.webp",
        "https://cdn.imagedeliveries.com/9000001/7f7d5b9825360b13377b7f7be183e1d3f9b141f3/6.webp",
        "https://cdn.imagedeliveries.com/9000001/5607a0d63a6a194296dea02735f0c353856a3207/7.webp",
    ];

    fn fixture_urls() -> Vec<Url> {
        FIXTURE_SLIDES
            .iter()
            .map(|url| Url::parse(url).expect("fixture Slide URL"))
            .collect()
    }

    #[test]
    fn splits_the_sanitized_fixture_at_every_byte_position() {
        let envelopes = extract_flight_envelopes(FIXTURE).expect("fixture Flight envelopes");
        let buffer = join_envelopes(&envelopes);
        assert_eq!(buffer.len(), 18_155, "fixture Flight buffer size");
        let expected = fixture_urls();

        for split in 0..=buffer.len() {
            let chunks = [
                FlightEnvelope {
                    bytes: buffer[..split].to_vec(),
                },
                FlightEnvelope {
                    bytes: buffer[split..].to_vec(),
                },
            ];
            let actual = decode_envelopes(&chunks, FIXTURE_ARTICLE_ID)
                .unwrap_or_else(|error| panic!("split at byte {split} failed: {error:?}"));
            assert_eq!(actual, expected, "split at byte {split}");
        }
    }

    #[test]
    fn script_scanner_reads_every_push_in_order_and_ignores_decoys() {
        let source = r#"
const decoyString = "self.__next_f.push([1,\"decoy\"])";
const decoyTemplate = `self.__next_f.push([1,"${"}"}decoy"])`;
// self.__next_f.push([1,"comment decoy"])
/* self.__next_f.push([1,"block decoy"]) */
window.other.push([1,"other"]);
notself.__next_f.push([1,"not a Flight call"]);
(self.__next_f = self.__next_f || []).push([0]);
self.__next_f.push([1, "one"]); /* between */ self.__next_f.push([2, null]);
self.__next_f.push([3, "YWJj"]);
"#;
        assert_eq!(
            flight_push_arguments(source).expect("scan Flight pushes"),
            vec!["[0]", "[1, \"one\"]", "[2, null]", "[3, \"YWJj\"]"]
        );
        assert_eq!(
            flight_push_arguments("Array.prototype.push.call([], 1); other.push([1, \"x\"]);")
                .expect("scan non-Flight pushes"),
            Vec::<&str>::new()
        );

        let regex_and_other_decoys = r#"
const quote = /"/;
const decoy = /self\.__next_f\.push\(\[1,"decoy"\]\)/;
const ratio = 6 / 2;
if (self.__next_f.push) { }
foo.self.__next_f.push([1,"dotted decoy"]);
self.__next_f.push([1,"real"]);
"#;
        assert_eq!(
            flight_push_arguments(regex_and_other_decoys).expect("scan regex decoys"),
            vec![r#"[1,"real"]"#]
        );
    }

    #[test]
    fn script_scanner_rejects_unterminated_flight_calls_and_strings() {
        for source in [
            r#"self.__next_f.push([1,"abc"#,
            r#"self.__next_f.push([1,"abc\")"#,
            r#"self.__next_f.push([1,"unterminated)"#,
            "const value = \"unterminated",
            "const value = `unterminated",
            r#"self.__next_f.push([1, "ok"]"#,
            "self.__next_f.push",
            "(self.__next_f=self.__next_f||[]).push",
        ] {
            assert!(
                flight_push_arguments(source).is_err(),
                "source must be rejected: {source:?}"
            );
        }
        assert_eq!(
            flight_push_arguments("self.__next_f.push([1,\"ok\"])").expect("complete call"),
            vec!["[1,\"ok\"]"]
        );

        let mut deeply_nested = String::from("const value = ");
        for _ in 0..100 {
            deeply_nested.push_str("`${");
        }
        deeply_nested.push('1');
        for _ in 0..100 {
            deeply_nested.push_str("}`");
        }
        assert!(
            flight_push_arguments(&deeply_nested).is_err(),
            "deeply nested template literals must fail instead of overflowing the stack"
        );
    }

    #[test]
    fn envelope_decoding_ignores_bootstrap_and_form_state_and_rejects_bad_kinds() {
        assert_eq!(decode_push_argument("[0]").expect("bootstrap"), None);
        assert_eq!(decode_push_argument("[2, null]").expect("form state"), None);
        assert_eq!(
            decode_push_argument("[1, \"ab\"]").expect("text envelope"),
            Some(FlightEnvelope {
                bytes: b"ab".to_vec()
            })
        );
        assert_eq!(
            decode_push_argument("[3, \"aGk=\"]").expect("binary envelope"),
            Some(FlightEnvelope {
                bytes: b"hi".to_vec()
            })
        );
        for invalid in [
            "[]",
            "[1, 42]",
            "[3, 42]",
            "[3, \"%%%\"]",
            "[4, \"abc\"]",
            "[0, \"extra\"] trailing",
            "not JSON",
            "\"text\"",
        ] {
            assert!(
                decode_push_argument(invalid).is_err(),
                "envelope must be rejected: {invalid:?}"
            );
        }
    }
}
