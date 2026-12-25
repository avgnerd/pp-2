//! Simple viewer Flight parser for the walking skeleton.
//!
//! It extracts inline `self.__next_f.push(...)` text chunks in DOM order,
//! concatenates them, and locates the requested **Article**'s
//! `{"articleId":"<id>","slides":[{"src":"..."}]}` object. The full staged
//! Flight decoder (reference resolution, T-row boundaries, ambiguity rules)
//! belongs to a later ticket; this parser fails explicitly when the
//! **Slide Sequence** cannot be found.

use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

use crate::error::SiteLayoutError;

pub(crate) fn parse_slide_sequence(
    html: &str,
    article_id: u64,
) -> Result<Vec<Url>, SiteLayoutError> {
    let document = Html::parse_document(html);
    let script_selector = Selector::parse("script").expect("static script selector");
    let mut flight_text = String::new();
    let mut saw_next_f = false;

    for script in document.select(&script_selector) {
        let source = script.text().collect::<String>();
        if !source.contains("__next_f") {
            continue;
        }
        saw_next_f = true;
        for argument in top_level_push_arguments(&source)? {
            let parsed: Value = serde_json::from_str(&argument).map_err(|error| {
                SiteLayoutError::new(format!(
                    "Could not decode a Next.js Flight push call: {error}"
                ))
            })?;
            let Some(items) = parsed.as_array() else {
                continue;
            };
            if items.first().and_then(Value::as_u64) != Some(1) {
                continue;
            }
            let payload = items.get(1).and_then(Value::as_str).ok_or_else(|| {
                SiteLayoutError::new("A Next.js Flight text chunk did not carry a string payload")
            })?;
            flight_text.push_str(payload);
        }
    }

    if !saw_next_f || flight_text.is_empty() {
        return Err(SiteLayoutError::new(
            "Viewer document did not contain a Flight payload, so the Slide Sequence could not be found"
        ));
    }

    find_slide_sequence(&flight_text, article_id)
}

/// Returns the arguments of `.push(...)` calls that appear at the top level of
/// a script (string literals are skipped).
fn top_level_push_arguments(source: &str) -> Result<Vec<String>, SiteLayoutError> {
    const NEEDLE: &[u8] = b".push(";
    let bytes = source.as_bytes();
    let mut arguments = Vec::new();
    let mut index = 0usize;
    let mut quote: Option<u8> = None;

    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        if matches!(byte, b'"' | b'\'' | b'`') {
            quote = Some(byte);
            index += 1;
            continue;
        }
        if bytes[index..].starts_with(NEEDLE) {
            let argument_start = index + NEEDLE.len();
            let argument_end = find_matching_paren(bytes, argument_start)
                .ok_or_else(|| SiteLayoutError::new("Unterminated Next.js Flight push call"))?;
            arguments.push(source[argument_start..argument_end].to_string());
            index = argument_end + 1;
            continue;
        }
        index += 1;
    }

    Ok(arguments)
}

fn find_matching_paren(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' | b'`' => quote = Some(byte),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn find_slide_sequence(flight_text: &str, article_id: u64) -> Result<Vec<Url>, SiteLayoutError> {
    const KEY: &str = "\"articleId\"";
    let requested_id = article_id.to_string();
    let mut candidates: Vec<(usize, serde_json::Map<String, Value>)> = Vec::new();
    let mut search_from = 0usize;

    while let Some(offset) = flight_text[search_from..].find(KEY) {
        let key_start = search_from + offset;
        search_from = key_start + KEY.len();
        if is_escaped(flight_text, key_start) {
            continue;
        }

        let bytes = flight_text.as_bytes();
        let mut cursor = key_start + KEY.len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b':' {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let value = next_json_value(flight_text, cursor);
        if !matches!(value, Some(Value::String(ref value)) if *value == requested_id) {
            continue;
        }

        for start in brace_candidates_before(flight_text, key_start) {
            let Some(object) = parse_object_at(flight_text, start) else {
                continue;
            };
            if object.get("articleId").and_then(Value::as_str) != Some(requested_id.as_str()) {
                continue;
            }
            if !candidates.iter().any(|(existing, _)| *existing == start) {
                candidates.push((start, object));
            }
            break;
        }
    }

    let Some((_, candidate)) = candidates.first() else {
        return Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} was not found in the viewer Flight payload"
        )));
    };
    if candidates.len() > 1 {
        return Err(SiteLayoutError::new(format!(
            "The viewer Flight payload contains more than one Slide Sequence for Article {article_id}"
        )));
    }

    let slides_value = candidate.get("slides").ok_or_else(|| {
        SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} has no \"slides\" array"
        ))
    })?;
    let slides = slides_value.as_array().ok_or_else(|| {
        SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} has a non-array \"slides\" value"
        ))
    })?;
    if slides.is_empty() {
        return Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} is empty"
        )));
    }

    let mut urls = Vec::with_capacity(slides.len());
    for (index, slide) in slides.iter().enumerate() {
        let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let src = slide.get("src").and_then(Value::as_str).ok_or_else(|| {
            SiteLayoutError::for_slide(
                position,
                format!(
                "Slide Sequence entry {position} for Article {article_id} has no string \"src\""
            ),
            )
        })?;
        let url = Url::parse(src).map_err(|error| {
            SiteLayoutError::for_slide(position, format!(
                "Slide Sequence entry {position} for Article {article_id} is not an absolute URL ({src:?}): {error}"
            ))
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SiteLayoutError::for_slide(position, format!(
                "Slide Sequence entry {position} for Article {article_id} uses an unsupported URL scheme: {src:?}"
            )));
        }
        urls.push(url);
    }
    Ok(urls)
}

fn is_escaped(text: &str, index: usize) -> bool {
    text.as_bytes()[..index]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count()
        % 2
        == 1
}

fn next_json_value(text: &str, start: usize) -> Option<Value> {
    let mut stream = serde_json::Deserializer::from_str(text.get(start..)?).into_iter::<Value>();
    stream.next()?.ok()
}

fn parse_object_at(text: &str, start: usize) -> Option<serde_json::Map<String, Value>> {
    let mut stream = serde_json::Deserializer::from_str(text.get(start..)?).into_iter::<Value>();
    match stream.next()? {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

fn brace_candidates_before(text: &str, key_start: usize) -> Vec<usize> {
    let bytes = text.as_bytes();
    let lower = key_start.saturating_sub(4096);
    let mut candidates = Vec::new();
    let mut index = key_start;
    while index > lower {
        index -= 1;
        if bytes[index] == b'{' {
            candidates.push(index);
        }
    }
    candidates
}
