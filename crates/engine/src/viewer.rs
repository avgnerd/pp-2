//! viewer 문서의 Next.js Flight 스트림에서 요청한 **Article** 의
//! **Slide Sequence** 를 읽는다.
//!
//! 단계는 네 가지다.
//!
//! 1. 문서 순서대로 `<script>` 를 본다. 실행되는 스크립트(`type` 이 없거나
//!    비었거나 JavaScript MIME 또는 `module`) 안에 `__next_f` 가 있으면 전체가
//!    정해진 push 문법과 맞아야 한다. 그 문법은
//!    `self.__next_f.push(<JSON>)` 또는
//!    `(self.__next_f=self.__next_f||[]).push(<JSON>)` 를 `;` 로 이은 것이고,
//!    마지막 호출 뒤에는 공백과 선택적 `;` 하나가 붙을 수 있다. 맞지 않으면
//!    조용히 버리지 않고 `SiteLayoutError` 로 끝낸다. 실행되지 않는 `type` 의
//!    스크립트는 무시한다. 인자 하나는 `serde_json` 스트림 역직렬화로 값 하나를
//!    읽고 그 바로 뒤의 `)` 를 확인한다.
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
//! `T` 행은 언제나 UTF-8 글자이며 JSON 모델로 재해석하지 않는다.

mod flight;

use base64::Engine as _;
use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

use crate::error::SiteLayoutError;

const DIRECT_PUSH_PREFIX: &str = "self.__next_f.push(";
const BOOTSTRAP_PUSH_PREFIX: &str = "(self.__next_f=self.__next_f||[]).push(";

/// HTML 명세가 JavaScript MIME 타입으로 분류하는 essence 목록.
const JAVASCRIPT_MIME_TYPES: &[&str] = &[
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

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
    let payload = extract_flight_payload(html)?;
    decode_flight_payload(payload.as_deref(), article_id)
}

/// viewer 문서의 Flight 본문 바이트를 문서 순서대로 한 버퍼에 모은다.
///
/// 본문 봉투(`1`·`3`)가 하나도 없으면 `None`, 하나 이상 있으면 `Some` 이다.
/// 본문 봉투가 빈 문자열이어도 `Some(Vec::new())` 로 남겨, 본문 봉투 자체가
/// 없던 문서와 빈 본문을 구분한다.
fn extract_flight_payload(html: &str) -> Result<Option<Vec<u8>>, SiteLayoutError> {
    let document = Html::parse_document(html);
    let script_selector = Selector::parse("script").expect("static script selector");
    let mut payload = None;
    for script in document.select(&script_selector) {
        if !script
            .value()
            .attr("type")
            .is_none_or(is_executable_script_type)
        {
            continue;
        }
        let source = script.text().collect::<String>();
        if !source.contains("__next_f") {
            continue;
        }
        for value in flight_push_values(&source)? {
            append_push_payload(value, &mut payload)?;
        }
    }
    Ok(payload)
}

/// HTML 의 script type 이 실행되는 종류인지 판단한다.
///
/// `type` 이 없거나 비어 있거나 `module` 이면 실행된다. JavaScript MIME 은
/// 파라미터(`; charset=...`)를 뗀 essence 로 대소문자 없이 비교한다.
fn is_executable_script_type(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("module") {
        return true;
    }
    let essence = trimmed
        .split_once(';')
        .map_or(trimmed, |(essence, _)| essence)
        .trim();
    JAVASCRIPT_MIME_TYPES
        .iter()
        .any(|mime| essence.eq_ignore_ascii_case(mime))
}

/// Next.js 가 만든 Flight 스크립트 하나에서 push 인자 JSON 값들을 읽는다.
///
/// 호출자는 실행되는 스크립트 가운데 `__next_f` 가 든 것만 넘긴다. 따라서
/// 공백을 뺀 시작부터 직접 push 또는 bootstrap push 형태여야 하고, 끝까지 같은
/// 문법이어야 한다. 어긋나면 형식 오류다. 인자는 `serde_json` 스트림
/// 역직렬화로 값 하나만 읽고 그 위치에서 `)` 를 확인하므로 괄호를 직접 세지
/// 않는다. 호출 사이는 `;` 로 잇고 마지막 호출 뒤에는 공백과 선택적 `;`
/// 하나를 허용한다. `;` 뒤에 다른 글이 오면 형식 오류다.
fn flight_push_values(source: &str) -> Result<Vec<Value>, SiteLayoutError> {
    let mut remaining = source.trim();

    let mut values = Vec::new();
    loop {
        let prefix = if remaining.starts_with(BOOTSTRAP_PUSH_PREFIX) {
            BOOTSTRAP_PUSH_PREFIX
        } else if remaining.starts_with(DIRECT_PUSH_PREFIX) {
            DIRECT_PUSH_PREFIX
        } else {
            return Err(layout_error(format!(
                "expected a Next.js Flight push call, found {:?}",
                remaining.chars().take(40).collect::<String>()
            )));
        };
        let after_open = &remaining[prefix.len()..];
        let mut stream = serde_json::Deserializer::from_str(after_open).into_iter::<Value>();
        let Some(result) = stream.next() else {
            return Err(layout_error(
                "a Next.js Flight push call did not contain a JSON argument",
            ));
        };
        let value = result.map_err(|error| {
            layout_error(format!(
                "a Next.js Flight push argument was not valid JSON: {error}"
            ))
        })?;
        let consumed = stream.byte_offset();
        let after_value = after_open[consumed..].trim_start();
        let Some(after_close) = after_value.strip_prefix(')') else {
            return Err(layout_error(
                "a Next.js Flight push JSON argument was not followed by ')'",
            ));
        };
        values.push(value);

        let after_call = after_close.trim_start();
        if after_call.is_empty() {
            break;
        }
        let Some(after_separator) = after_call.strip_prefix(';') else {
            return Err(layout_error(
                "a Next.js Flight script had a tail outside the push grammar",
            ));
        };
        remaining = after_separator.trim_start();
        if remaining.is_empty() {
            break;
        }
    }
    Ok(values)
}

/// 하나의 Next.js Flight push 인자 값을 해석해 본문 바이트를 `payload` 에
/// 바로 이어 붙인다.
///
/// `0`·`2` 는 본문이 아니므로 `payload` 를 건드리지 않는다. `1` 은 텍스트를
/// UTF-8 바이트로, `3` 은 base64 를 디코딩한 원시 바이트로 붙인다.
fn append_push_payload(value: Value, payload: &mut Option<Vec<u8>>) -> Result<(), SiteLayoutError> {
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
        0 | 2 => Ok(()),
        1 => {
            let Some(text) = items.get(1).and_then(Value::as_str) else {
                return Err(layout_error(
                    "a Next.js Flight text envelope did not carry a string payload",
                ));
            };
            payload
                .get_or_insert_with(Vec::new)
                .extend_from_slice(text.as_bytes());
            Ok(())
        }
        3 => {
            let Some(encoded) = items.get(1).and_then(Value::as_str) else {
                return Err(layout_error(
                    "a Next.js Flight binary envelope did not carry a base64 string payload",
                ));
            };
            let buffer = payload.get_or_insert_with(Vec::new);
            base64::engine::general_purpose::STANDARD
                .decode_vec(encoded, buffer)
                .map_err(|error| {
                    layout_error(format!(
                        "a Next.js Flight binary envelope was not valid base64: {error}"
                    ))
                })
        }
        other => Err(layout_error(format!(
            "unknown Next.js Flight envelope kind {other}; refusing to skip a chunk that might carry part of the Slide Sequence"
        ))),
    }
}

fn decode_flight_payload(
    payload: Option<&[u8]>,
    article_id: u64,
) -> Result<Vec<Url>, SiteLayoutError> {
    let Some(buffer) = payload else {
        return Err(SiteLayoutError::new(
            "Viewer document did not contain a Flight payload, so the Slide Sequence could not be found",
        ));
    };
    if buffer.is_empty() {
        return Err(SiteLayoutError::new(
            "The viewer Flight payload was empty, so the Slide Sequence could not be found",
        ));
    }
    let sources = flight::decode_slide_sources(buffer, article_id)?;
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

    /// Next.js `htmlEscapeJsonString` 처럼 JSON 문자열 리터럴을 HTML 스크립트에
    /// 안전하게 넣고, 비ASCII 문자도 `\uXXXX` 로 적는다.
    fn script_js_string(value: &str) -> String {
        let serialized = serde_json::to_string(value).expect("JSON string literal");
        let mut escaped = String::with_capacity(serialized.len());
        for character in serialized.chars() {
            match character {
                '&' => escaped.push_str("\\u0026"),
                '<' => escaped.push_str("\\u003c"),
                '>' => escaped.push_str("\\u003e"),
                '\u{2028}' => escaped.push_str("\\u2028"),
                '\u{2029}' => escaped.push_str("\\u2029"),
                character if character.is_ascii() => escaped.push(character),
                character => {
                    let mut units = [0u16; 2];
                    for unit in character.encode_utf16(&mut units).iter() {
                        escaped.push_str(&format!("\\u{unit:04x}"));
                    }
                }
            }
        }
        escaped
    }

    /// 버퍼를 지정한 위치에서 글자 봉투(1)와 바이너리 봉투(3)로 나눈 문서.
    ///
    /// 글자 봉투는 UTF-8 문자열이어야 하므로, 자를 위치가 문자 경계가 아니면
    /// 그 조각은 바이너리 봉투로 보낸다. 둘 다 글자로 표현할 수 없으면 바이너리
    /// 봉투 하나로 전체를 보낸다.
    fn mixed_envelope_document(buffer: &[u8], split: usize) -> String {
        let mut html = String::from(concat!(
            "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
            "<script>(self.__next_f=self.__next_f||[]).push([0]);",
            "self.__next_f.push([2,null])</script>",
        ));
        let prefix = std::str::from_utf8(&buffer[..split]).ok();
        let suffix = std::str::from_utf8(&buffer[split..]).ok();
        match (prefix, suffix) {
            (Some(prefix), _) => {
                let text = script_js_string(prefix);
                html.push_str(&format!("<script>self.__next_f.push([1,{text}])</script>"));
                let binary = base64::engine::general_purpose::STANDARD.encode(&buffer[split..]);
                html.push_str(&format!(
                    "<script>self.__next_f.push([3,\"{binary}\"])</script>"
                ));
            }
            (None, Some(suffix)) => {
                let binary = base64::engine::general_purpose::STANDARD.encode(&buffer[..split]);
                html.push_str(&format!(
                    "<script>self.__next_f.push([3,\"{binary}\"])</script>"
                ));
                let text = script_js_string(suffix);
                html.push_str(&format!("<script>self.__next_f.push([1,{text}])</script>"));
            }
            (None, None) => {
                let binary = base64::engine::general_purpose::STANDARD.encode(buffer);
                html.push_str(&format!(
                    "<script>self.__next_f.push([3,\"{binary}\"])</script>"
                ));
            }
        }
        html.push_str("</body></html>");
        html
    }

    #[test]
    fn splits_the_sanitized_fixture_between_text_and_binary_envelopes_at_every_byte_position() {
        let buffer = extract_flight_payload(FIXTURE)
            .expect("fixture Flight payload")
            .expect("fixture should contain a Flight body");
        assert_eq!(buffer.len(), 18_155, "fixture Flight buffer size");
        let expected = fixture_urls();

        let total_splits = buffer.len() + 1;
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(8);
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for worker in 0..workers {
                let start = worker * total_splits / workers;
                let end = (worker + 1) * total_splits / workers;
                let buffer = &buffer;
                let expected = &expected;
                handles.push(scope.spawn(move || {
                    for split in start..end {
                        let html = mixed_envelope_document(buffer, split);
                        let actual = parse_slide_sequence(&html, FIXTURE_ARTICLE_ID)
                            .unwrap_or_else(|error| {
                                panic!("split at byte {split} failed: {error:?}")
                            });
                        assert_eq!(actual, *expected, "split at byte {split}");
                    }
                }));
            }
            for handle in handles {
                if let Err(payload) = handle.join() {
                    std::panic::resume_unwind(payload);
                }
            }
        });
    }

    #[test]
    fn mixed_envelopes_keep_a_referenced_first_row_at_every_split() {
        let article_id = 9_000_028;
        let leaf = "https://cdn.example/mixed-first-byte.webp";
        // 첫 바이트 `a` 를 잃으면 아래 Article 의 `$a` 참조가 사라진다.
        let text_row = format!("a:T{:x},{}", leaf.len(), leaf);
        let article = serde_json::json!({
            "articleId": article_id.to_string(),
            "slides": [{"src": "$a"}],
        });
        // 선행 0 이 있는 빈 T 행도 React 처럼 받는다.
        let empty_text_row = "000e:T00000000000000000000,";
        let buffer = format!("{text_row}{empty_text_row}1:{article}\n");
        let expected = vec![Url::parse(leaf).expect("leaf URL")];

        for split in 0..=buffer.len() {
            let html = mixed_envelope_document(buffer.as_bytes(), split);
            let actual = parse_slide_sequence(&html, article_id)
                .unwrap_or_else(|error| panic!("split at byte {split} failed: {error:?}"));
            assert_eq!(actual, expected, "split at byte {split}");
        }
    }

    #[test]
    fn keeps_no_payload_and_empty_payload_errors_distinct() {
        let no_flight = parse_slide_sequence("<html><body>nothing</body></html>", 1)
            .expect_err("no Flight script")
            .message;
        assert!(
            no_flight.contains("did not contain a Flight payload"),
            "{no_flight}"
        );

        let bootstrap_only = parse_slide_sequence(
            r#"<script>(self.__next_f=self.__next_f||[]).push([0])</script>"#,
            1,
        )
        .expect_err("bootstrap only")
        .message;
        assert!(
            bootstrap_only.contains("did not contain a Flight payload"),
            "{bootstrap_only}"
        );

        for body in [
            r#"self.__next_f.push([1,""])"#,
            r#"self.__next_f.push([3,""])"#,
        ] {
            let empty_payload = parse_slide_sequence(&format!("<script>{body}</script>"), 1)
                .expect_err("empty Flight payload")
                .message;
            assert!(
                empty_payload.contains("Flight payload was empty"),
                "{empty_payload}"
            );
        }
    }
}
