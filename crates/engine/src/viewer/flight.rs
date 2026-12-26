//! viewer 문서의 Flight 바이트 버퍼에서 **Slide Sequence** 를 찾는다.
//!
//! 행 프레이밍과 참조 문자열 규칙은 React v19.3.1 태그
//! (`61aa00df822d0eb76d0362eb8b6fdd3527693efe`)의
//! `packages/react-client/src/ReactFlightClient.js` 에 있는
//! `processBinaryChunk`, `processFullStringRow`, `parseModelString`,
//! `getOutlinedModel` 을 기준으로 했다. Next.js canary
//! `d026d93fbaab6b54ac344f7a87219233194f5bd7` 의
//! `use-flight-response.tsx` 는 이 바이트를 `self.__next_f.push` 봉투로 감싼다.
//!
//! 이 모듈은 바이트를 모두 이어 붙인 뒤에만 행을 읽는다. 행 경계는 push 경계와
//! 무관하고, `T` 행 길이는 UTF-8 바이트 수다. `T` 행은 언제나 글자이며 내용이
//! JSON 처럼 보여도 모델로 재해석하지 않는다. 참조는 요청한 **Article** 을
//! 판별하고 **Slide Sequence** 를 꺼내는 데 실제로 필요한 경로에서만 따라간다.
//! 따라서 관계없는 행의 미해결 참조나 순환은 오류가 아니다. 반면 참조 깊이
//! 한도를 넘거나 실제로 따라가는 경로에서 순환이 보이면 `SiteLayoutError` 로
//! 끝낸다. 해석 결과를 트리로 펼치지 않고 참조 위치마다 캐시하므로, 공유
//! 참조가 많은 입력도 결과 크기로 지수적으로 불어나지 않는다.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use super::layout_error;
use crate::error::SiteLayoutError;

/// React 19.3.1 이 `<hex length>,<bytes>` 형태로 읽는 행 태그 15개.
const LENGTH_PREFIXED_TAGS: &[u8] = b"TAOobUSsLlGgMmV";

/// React 19.3.1 `parseModelString` 가 별도 case 로 처리하는 대문자 접두사.
/// 이 가운데 `B`(Blob)·`D`(Date)·`E`(DEV eval) 는 16진 숫자와 겹치므로
/// 일반 `$<id>` 참조보다 먼저 특수 값으로 분류해야 한다.
const SPECIAL_UPPERCASE_PREFIXES: &[u8] = b"STQWBKZINDPEYH";

/// 동시에 활성인 참조 해석 단계의 한도.
///
/// 실제 fixture 의 참조 사슬은 두세 단계뿐이라 넉넉하고, 악의적인 사슬은
/// 64 단계에서 멈춘다. 한도를 넘으면 성공으로 끝내지 않고 형식 오류를 낸다.
const MAX_REFERENCE_DEPTH: usize = 64;

/// Slide `src` 바이트 길이 합의 고정 상한(16 MiB).
///
/// 여러 Slide 가 참조로 같은 주소를 공유하면 정상 문서의 합이 Flight 본문보다
/// 길어질 수 있으므로 본문 길이를 기준으로 삼을 수 없다. 실제 주소는 90바이트
/// 안팎이라 16만 장을 넘어야 닿는 값이다.
const MAX_TOTAL_SLIDE_SRC_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolveError {
    Cycle,
    DepthExceeded,
    MissingRow(u64),
    InvalidPath,
    MalformedReference(String),
    UnsupportedSpecial(String),
    ExpectedString,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cycle => write!(
                formatter,
                "a cycle was found while resolving Flight references"
            ),
            Self::DepthExceeded => write!(
                formatter,
                "the Flight reference depth limit of {MAX_REFERENCE_DEPTH} was exceeded"
            ),
            Self::MissingRow(id) => {
                write!(formatter, "Flight reference points to missing row {id:x}")
            }
            Self::InvalidPath => write!(formatter, "a Flight reference path could not be resolved"),
            Self::MalformedReference(value) => {
                write!(formatter, "malformed Flight reference {value:?}")
            }
            Self::UnsupportedSpecial(value) => {
                write!(formatter, "unsupported Flight special value {value:?}")
            }
            Self::ExpectedString => write!(formatter, "the Flight value is not a string"),
        }
    }
}

#[derive(Clone, Debug)]
enum Target<'a> {
    Raw(&'a Value),
    EscapedString(&'a str),
}

#[derive(Debug)]
struct RowSet {
    values: HashMap<u64, Value>,
    /// JSON 모델 행 id. 후보 탐색은 이 순서만 훑는다.
    order: Vec<u64>,
    /// React `T` 행 루트 `Value` 의 주소. 이 문자열은 참조로 재해석하지 않는다.
    text_roots: HashSet<*const Value>,
}

impl RowSet {
    fn is_text_root(&self, value: &Value) -> bool {
        self.text_roots.contains(&std::ptr::from_ref(value))
    }
}

/// 버퍼 전체를 행으로 나눈다.
///
/// React 처럼 행 id 는 `:` 앞의 16진수이고, 빈 id 도 전역 행으로 허용한다
/// (실제 writer 는 hint/console/time-origin 행에만 쓴다). 대소문자 16진수를
/// 모두 받지만 writer 는 소문자만 낸다. 길이 태그 뒤에는 LF 가 없고 newline
/// 태그 뒤에는 LF 가 하나 붙는다. 마지막 행까지 온전하지 않으면 앞에서 이미
/// Article 을 찾았더라도 오류다.
fn parse_rows(buffer: &[u8]) -> Result<RowSet, SiteLayoutError> {
    let mut rows = RowSet {
        values: HashMap::new(),
        order: Vec::new(),
        text_roots: HashSet::new(),
    };
    let mut text_row_ids = Vec::new();
    let mut cursor = 0usize;
    while cursor < buffer.len() {
        let row_start = cursor;

        let mut row_id = 0u64;
        loop {
            let Some(&byte) = buffer.get(cursor) else {
                return Err(layout_error(format!(
                    "the row at byte {row_start} is truncated before the ':' after its hex id"
                )));
            };
            if byte == b':' {
                cursor += 1;
                break;
            }
            let Some(nibble) = hex_nibble(byte) else {
                return Err(layout_error(format!(
                    "the row at byte {row_start} has a non-hex id byte 0x{byte:02x}"
                )));
            };
            row_id = row_id
                .checked_mul(16)
                .and_then(|value| value.checked_add(u64::from(nibble)))
                .ok_or_else(|| layout_error(format!("the row id at byte {row_start} overflows")))?;
            cursor += 1;
        }

        let tag_position = cursor;
        let Some(&tag) = buffer.get(cursor) else {
            return Err(layout_error(format!(
                "Flight row {row_id:x} is truncated before its tag"
            )));
        };
        cursor += 1;

        if LENGTH_PREFIXED_TAGS.contains(&tag) {
            let mut length = 0usize;
            loop {
                let Some(&byte) = buffer.get(cursor) else {
                    return Err(layout_error(format!(
                        "Flight row {row_id:x} is truncated in its length prefix"
                    )));
                };
                if byte == b',' {
                    cursor += 1;
                    break;
                }
                let Some(nibble) = hex_nibble(byte) else {
                    return Err(layout_error(format!(
                        "Flight row {row_id:x} has a non-hex length byte 0x{byte:02x}"
                    )));
                };
                length = length
                    .checked_mul(16)
                    .and_then(|value| value.checked_add(usize::from(nibble)))
                    .ok_or_else(|| {
                        layout_error(format!("Flight row {row_id:x} has a length overflow"))
                    })?;
                cursor += 1;
            }
            let payload_end = cursor.checked_add(length).ok_or_else(|| {
                layout_error(format!("Flight row {row_id:x} has a length overflow"))
            })?;
            if payload_end > buffer.len() {
                return Err(layout_error(format!(
                    "Flight row {row_id:x} is truncated: declared {length} bytes but only {} remain",
                    buffer.len() - cursor
                )));
            }
            let payload = &buffer[cursor..payload_end];
            if tag == b'T' {
                let text = std::str::from_utf8(payload).map_err(|error| {
                    layout_error(format!(
                        "Flight row {row_id:x} is a T row whose {length}-byte payload is not valid UTF-8: {error}"
                    ))
                })?;
                insert_row(&mut rows, row_id, Value::String(text.to_owned()))?;
                text_row_ids.push(row_id);
            }
            // T 가 아닌 길이 프리픽스 행(바이너리/스트림 조각)은 경계만 정확히
            // 소비하고 모델 값으로 쓰지 않는다.
            cursor = payload_end;
            continue;
        }

        let Some(relative_newline) = buffer[cursor..].iter().position(|byte| *byte == b'\n') else {
            return Err(layout_error(format!(
                "Flight row {row_id:x} at byte {row_start} is truncated: no LF terminator"
            )));
        };
        let newline = cursor + relative_newline;
        cursor = newline + 1;

        if is_newline_tag(tag) {
            continue;
        }

        // newline 태그가 아니면 이 바이트는 태그가 아니라 JSON 데이터의 첫
        // 바이트다. JSON 은 대문자·`#`·`r`·`x` 로 시작할 수 없으므로 위의
        // newline 태그 판정만으로 모델 행과 나머지가 갈린다.
        let json_bytes = &buffer[tag_position..newline];
        let text = std::str::from_utf8(json_bytes).map_err(|error| {
            layout_error(format!(
                "Flight row {row_id:x} has a JSON model that is not valid UTF-8: {error}"
            ))
        })?;
        let value = serde_json::from_str::<Value>(text).map_err(|error| {
            layout_error(format!(
                "Flight row {row_id:x} has a JSON model that could not be parsed: {error}"
            ))
        })?;
        insert_model_row(&mut rows, row_id, value)?;
    }
    rows.text_roots = text_row_ids
        .into_iter()
        .filter_map(|id| rows.values.get(&id).map(std::ptr::from_ref))
        .collect();
    Ok(rows)
}

/// React 19.3.1 의 byte parser 가 newline 종료 태그로 소비하는 바이트.
///
/// 길이 프리픽스 태그는 그 전에 처리하므로 여기서는 해당하지 않는다.
fn is_newline_tag(byte: u8) -> bool {
    byte.is_ascii_uppercase() || matches!(byte, b'#' | b'r' | b'x')
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn insert_row(rows: &mut RowSet, id: u64, value: Value) -> Result<(), SiteLayoutError> {
    if rows.values.contains_key(&id) {
        return Err(layout_error(format!(
            "Flight row id {id:x} is defined more than once"
        )));
    }
    rows.values.insert(id, value);
    Ok(())
}

fn insert_model_row(rows: &mut RowSet, id: u64, value: Value) -> Result<(), SiteLayoutError> {
    insert_row(rows, id, value)?;
    rows.order.push(id);
    Ok(())
}

/// 요청한 **Article** 의 **Slide Sequence** 원문 URL 들을 찾는다.
///
/// 반환값은 URL 검증 전의 문자열이다. URL 파싱과 스킴 검사는 `viewer.rs` 가
/// 기존 오류 메시지와 `slide_index` 계약을 지키며 수행한다. 원문 `src` 의
/// 바이트 길이 합이 고정 상한을 넘으면 복제하기 전에 실패한다.
pub(super) fn decode_slide_sources(
    buffer: &[u8],
    article_id: u64,
) -> Result<Vec<String>, SiteLayoutError> {
    let rows = parse_rows(buffer)?;
    let mut resolver = Resolver::new(&rows);
    let candidates = resolver.find_article_candidates(article_id)?;
    match candidates.as_slice() {
        [] => Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} was not found in the viewer Flight payload"
        ))),
        [candidate] => {
            let sources = resolver.extract_slide_sources(candidate, article_id)?;
            let mut total_src_len = 0usize;
            for src in &sources {
                total_src_len = total_src_len
                    .checked_add(src.len())
                    .filter(|&total| total <= MAX_TOTAL_SLIDE_SRC_BYTES)
                    .ok_or_else(|| {
                        layout_error(format!(
                            "the total Slide \"src\" length for Article {article_id} exceeds the 16 MiB limit"
                        ))
                    })?;
            }
            Ok(sources.into_iter().map(str::to_owned).collect())
        }
        candidates => Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} is ambiguous: {} different matching objects were found in the viewer Flight payload",
            candidates.len()
        ))),
    }
}

struct Resolver<'a> {
    rows: &'a RowSet,
    /// 참조 문자열 `Value` 의 주소별 해석 결과. 공유 참조가 많아도 한 번만 따라간다.
    cache: HashMap<*const Value, CachedTarget<'a>>,
}

#[derive(Clone, Debug)]
struct CachedTarget<'a> {
    target: Target<'a>,
    /// 이 참조 `Value` 에서 해석을 시작했을 때 동시에 활성인 참조 수의 최댓값.
    depth: usize,
}

#[derive(Default)]
struct Resolution {
    stack: Vec<*const Value>,
    /// 현재 해석에서 도달한 가장 깊은 활성 참조 수. 캐시가 대신한 하위 사슬의
    /// 깊이도 함께 더해 계산한다.
    peak_depth: usize,
}

impl<'a> Resolver<'a> {
    fn new(rows: &'a RowSet) -> Self {
        Self {
            rows,
            cache: HashMap::new(),
        }
    }

    fn find_article_candidates(
        &mut self,
        article_id: u64,
    ) -> Result<Vec<&'a Value>, SiteLayoutError> {
        let requested = article_id.to_string();
        let mut candidates = Vec::new();
        let mut deferred_error: Option<SiteLayoutError> = None;
        let rows = self.rows;
        for row_id in &rows.order {
            let Some(root) = rows.values.get(row_id) else {
                continue;
            };
            self.visit_article_candidates(
                root,
                &requested,
                article_id,
                &mut candidates,
                &mut deferred_error,
            );
        }
        if candidates.is_empty() {
            if let Some(error) = deferred_error {
                return Err(error);
            }
        }
        Ok(candidates)
    }

    fn visit_article_candidates(
        &mut self,
        value: &'a Value,
        requested: &str,
        article_id: u64,
        candidates: &mut Vec<&'a Value>,
        deferred_error: &mut Option<SiteLayoutError>,
    ) {
        match value {
            Value::Object(map) => {
                if let Some(article_id_value) = map.get("articleId") {
                    if let Some(text) = article_id_value.as_str() {
                        if text == requested {
                            candidates.push(value);
                        } else if text.starts_with('$') {
                            match self.resolve_string(article_id_value) {
                                Ok(resolved) if resolved == requested => candidates.push(value),
                                Ok(_) => {}
                                Err(ResolveError::Cycle) => {
                                    if deferred_error.is_none() {
                                        *deferred_error = Some(layout_error(format!(
                                            "a reference cycle was found while resolving an articleId for Article {article_id}"
                                        )));
                                    }
                                }
                                Err(ResolveError::DepthExceeded) => {
                                    if deferred_error.is_none() {
                                        *deferred_error = Some(layout_error(format!(
                                            "the reference depth limit of {MAX_REFERENCE_DEPTH} was exceeded while resolving an articleId for Article {article_id}"
                                        )));
                                    }
                                }
                                // 관계없는 객체의 articleId 가 풀리지 않거나 지원하지
                                // 않는 특수 값이면 후보가 아닐 뿐 오류가 아니다.
                                Err(_) => {}
                            }
                        }
                    }
                }
                for child in map.values() {
                    if matches!(child, Value::Object(_) | Value::Array(_)) {
                        self.visit_article_candidates(
                            child,
                            requested,
                            article_id,
                            candidates,
                            deferred_error,
                        );
                    }
                }
            }
            Value::Array(items) => {
                for child in items {
                    if matches!(child, Value::Object(_) | Value::Array(_)) {
                        self.visit_article_candidates(
                            child,
                            requested,
                            article_id,
                            candidates,
                            deferred_error,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    /// Slide `src` 원문을 본문에서 빌린 채로 모은다. 복제와 합계 검사는
    /// 호출자가 맡는다.
    fn extract_slide_sources(
        &mut self,
        article: &'a Value,
        article_id: u64,
    ) -> Result<Vec<&'a str>, SiteLayoutError> {
        let Some(slides_value) = article.get("slides") else {
            return Err(SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} has no \"slides\" array"
            )));
        };
        let slides_target = self.resolve_value(slides_value).map_err(|error| {
            SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} could not be resolved: {error}"
            ))
        })?;
        let slides = match slides_target {
            Target::Raw(Value::Array(items)) => items.as_slice(),
            Target::Raw(_) | Target::EscapedString(_) => {
                return Err(SiteLayoutError::new(format!(
                    "The Slide Sequence for Article {article_id} has a non-array \"slides\" value"
                )));
            }
        };
        if slides.is_empty() {
            return Err(SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} is empty"
            )));
        }

        let mut sources = Vec::with_capacity(slides.len());
        for (index, slide_value) in slides.iter().enumerate() {
            let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let element = self.resolve_value(slide_value).map_err(|error| {
                SiteLayoutError::for_slide(
                    position,
                    format!(
                        "Slide Sequence entry {position} for Article {article_id} could not be resolved: {error}"
                    ),
                )
            })?;
            let element_object = match element {
                Target::Raw(Value::Object(map)) => map,
                _ => {
                    return Err(SiteLayoutError::for_slide(
                        position,
                        format!(
                            "Slide Sequence entry {position} for Article {article_id} has no string \"src\""
                        ),
                    ));
                }
            };
            let Some(src_value) = element_object.get("src") else {
                return Err(SiteLayoutError::for_slide(
                    position,
                    format!(
                        "Slide Sequence entry {position} for Article {article_id} has no string \"src\""
                    ),
                ));
            };
            let src = self.resolve_string(src_value).map_err(|error| {
                SiteLayoutError::for_slide(
                    position,
                    format!(
                        "Slide Sequence entry {position} for Article {article_id} could not resolve its \"src\": {error}"
                    ),
                )
            })?;
            sources.push(src);
        }
        Ok(sources)
    }

    /// 값 하나를 해석한다. `$` 문자열이면 끝까지 따라가고, 경로가 있으면 그
    /// 대상을 경로로 내려간다. 참조 해석 규칙은 [`Resolver::resolve_at`] 한
    /// 곳에만 있다.
    fn resolve_value(&mut self, value: &'a Value) -> Result<Target<'a>, ResolveError> {
        let mut resolution = Resolution::default();
        let target = self.resolve_at(Target::Raw(value), &[], &mut resolution)?;
        debug_assert!(resolution.stack.is_empty());
        Ok(target)
    }

    /// 해석된 대상이 문자열일 때만 그 글자를 꺼낸다.
    fn resolve_string(&mut self, value: &'a Value) -> Result<&'a str, ResolveError> {
        match self.resolve_value(value)? {
            Target::EscapedString(text) => Ok(text),
            Target::Raw(Value::String(text)) => Ok(text.as_str()),
            Target::Raw(_) => Err(ResolveError::ExpectedString),
        }
    }

    fn resolve_model_string(
        &mut self,
        value: &'a str,
        origin: &'a Value,
        resolution: &mut Resolution,
    ) -> Result<Target<'a>, ResolveError> {
        match parse_model_string(value) {
            ModelString::Escaped(escaped) => Ok(Target::EscapedString(escaped)),
            ModelString::Reference { id, path } => {
                self.resolve_reference(id, &path, origin, resolution)
            }
            ModelString::UnsupportedSpecial => {
                Err(ResolveError::UnsupportedSpecial(value.to_owned()))
            }
            ModelString::Malformed => Err(ResolveError::MalformedReference(value.to_owned())),
        }
    }

    fn resolve_reference(
        &mut self,
        target_id: u64,
        path: &[&str],
        reference_origin: &'a Value,
        resolution: &mut Resolution,
    ) -> Result<Target<'a>, ResolveError> {
        let origin_key = std::ptr::from_ref(reference_origin);
        if resolution.stack.contains(&origin_key) {
            return Err(ResolveError::Cycle);
        }
        let base = resolution.stack.len();
        if let Some(cached) = self.cache.get(&origin_key) {
            let effective_depth = base + cached.depth;
            if effective_depth > MAX_REFERENCE_DEPTH {
                return Err(ResolveError::DepthExceeded);
            }
            resolution.peak_depth = resolution.peak_depth.max(effective_depth);
            return Ok(cached.target.clone());
        }
        if base >= MAX_REFERENCE_DEPTH {
            return Err(ResolveError::DepthExceeded);
        }
        let rows = self.rows;
        let Some(root) = rows.values.get(&target_id) else {
            return Err(ResolveError::MissingRow(target_id));
        };

        let outer_peak = resolution.peak_depth;
        resolution.stack.push(origin_key);
        resolution.peak_depth = resolution.stack.len();
        let result = self.resolve_at(Target::Raw(root), path, resolution);
        resolution.stack.pop();
        let local_peak = resolution.peak_depth;
        resolution.peak_depth = outer_peak.max(local_peak);
        let target = result?;
        let depth = local_peak - base;
        debug_assert!(depth >= 1);
        debug_assert!(base + depth <= MAX_REFERENCE_DEPTH);
        self.cache.insert(
            origin_key,
            CachedTarget {
                target: target.clone(),
                depth,
            },
        );
        Ok(target)
    }

    fn resolve_at(
        &mut self,
        mut target: Target<'a>,
        mut segments: &[&str],
        resolution: &mut Resolution,
    ) -> Result<Target<'a>, ResolveError> {
        loop {
            match target {
                Target::EscapedString(text) => {
                    if segments.is_empty() {
                        return Ok(Target::EscapedString(text));
                    }
                    return Err(ResolveError::InvalidPath);
                }
                Target::Raw(value) => {
                    if self.rows.is_text_root(value) {
                        if segments.is_empty() {
                            return Ok(Target::Raw(value));
                        }
                        return Err(ResolveError::InvalidPath);
                    }
                    let reference = match value {
                        Value::String(text) if text.starts_with('$') => Some(text.as_str()),
                        _ => None,
                    };
                    if let Some(reference) = reference {
                        target = self.resolve_model_string(reference, value, resolution)?;
                        continue;
                    }
                    if segments.is_empty() {
                        return Ok(Target::Raw(value));
                    }
                    let segment = segments[0];
                    let next = match value {
                        Value::Object(map) => map.get(segment),
                        Value::Array(items) => {
                            parse_array_index(segment).and_then(|index| items.get(index))
                        }
                        _ => None,
                    }
                    .ok_or(ResolveError::InvalidPath)?;
                    target = Target::Raw(next);
                    segments = &segments[1..];
                }
            }
        }
    }
}

fn parse_array_index(segment: &str) -> Option<usize> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if segment.len() > 1 && segment.starts_with('0') {
        // JS 배열의 own index 는 "01" 같은 선행 0 문자열을 갖지 않는다.
        return None;
    }
    segment.parse::<usize>().ok()
}

#[derive(Debug, PartialEq, Eq)]
enum ModelString<'a> {
    /// `$$...` 에서 `$` 하나를 뗀 문자열.
    Escaped(&'a str),
    Reference {
        id: u64,
        path: Vec<&'a str>,
    },
    UnsupportedSpecial,
    Malformed,
}

/// JSON 안의 `$` 문자열 하나를 React 19.3.1 의 참조 문법으로 읽는다.
///
/// - `$$...`: `$` 하나를 뗀 리터럴 문자열
/// - `$<hex>` / `$<hex>:<literal-key-chain>`: outlined model 참조
/// - `$L<hex>` (lazy), `$@<hex>` (Promise): 같은 행 값을 가리킨다. React 처럼
///   hex id 접두사만 읽고 suffix 는 경로로 쓰지 않는다.
///
/// 나머지 `$` 특수 값(`, `$undefined`, `$S...`, `$h...`, `$Q...` 등)은 이
/// 디코더가 풀지 않는다. 요청한 Article 을 꺼내는 데 필요하지 않으면 무시되고,
/// 필수 문자열 자리에서 만나면 형식 오류가 된다.
fn parse_model_string(value: &str) -> ModelString<'_> {
    let Some(after_dollar) = value.strip_prefix('$') else {
        return ModelString::Escaped(value);
    };
    if after_dollar.starts_with('$') {
        // `$$foo` -> `$foo`, `$$$foo` -> `$$foo`: leading `$` 하나만 뗀다.
        return ModelString::Escaped(after_dollar);
    }
    if after_dollar.is_empty() {
        // React element tuple 의 `"$"` sentinel 이다.
        return ModelString::UnsupportedSpecial;
    }
    for prefix in ["L", "@"] {
        if let Some(rest) = after_dollar.strip_prefix(prefix) {
            let digits = rest
                .bytes()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count();
            if digits == 0 {
                return ModelString::Malformed;
            }
            let id = match u64::from_str_radix(&rest[..digits], 16) {
                Ok(id) => id,
                Err(_) => return ModelString::Malformed,
            };
            // React 19.3.1 의 `$L`/`$@` 는 parseInt 로 id 만 읽고 `:path` 를
            // 경로로 해석하지 않는다.
            return ModelString::Reference {
                id,
                path: Vec::new(),
            };
        }
    }

    if let Some(first) = after_dollar.as_bytes().first() {
        if SPECIAL_UPPERCASE_PREFIXES.contains(first) {
            return ModelString::UnsupportedSpecial;
        }
    }

    let (id_part, path) = match after_dollar.split_once(':') {
        Some((id_part, path_part)) => (id_part, Some(path_part)),
        None => (after_dollar, None),
    };
    if id_part.is_empty() || !id_part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return ModelString::UnsupportedSpecial;
    }
    let Ok(id) = u64::from_str_radix(id_part, 16) else {
        return ModelString::Malformed;
    };
    let path = match path {
        Some(path) => path.split(':').collect(),
        None => Vec::new(),
    };
    ModelString::Reference { id, path }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_strings_cover_escapes_lazy_promise_and_paths() {
        assert_eq!(parse_model_string("$$"), ModelString::Escaped("$"));
        assert_eq!(parse_model_string("$$foo"), ModelString::Escaped("$foo"));
        assert_eq!(parse_model_string("$$$foo"), ModelString::Escaped("$$foo"));
        assert_eq!(
            parse_model_string("$1"),
            ModelString::Reference {
                id: 1,
                path: Vec::new(),
            }
        );
        assert_eq!(
            parse_model_string("$a"),
            ModelString::Reference {
                id: 10,
                path: Vec::new(),
            }
        );
        assert_eq!(
            parse_model_string("$L2"),
            ModelString::Reference {
                id: 2,
                path: Vec::new(),
            }
        );
        assert_eq!(
            parse_model_string("$@a"),
            ModelString::Reference {
                id: 10,
                path: Vec::new(),
            }
        );
        assert_eq!(
            parse_model_string("$2:slides:0"),
            ModelString::Reference {
                id: 2,
                path: vec!["slides", "0"],
            }
        );
        // React 19.3.1 의 $L/$@ 는 hex id 접두사만 읽고 suffix 를 경로로 쓰지 않는다.
        assert_eq!(
            parse_model_string("$L2:ignored"),
            ModelString::Reference {
                id: 2,
                path: Vec::new(),
            }
        );
        assert_eq!(
            parse_model_string("$@2:ignored"),
            ModelString::Reference {
                id: 2,
                path: Vec::new(),
            }
        );
        assert_eq!(parse_model_string("$"), ModelString::UnsupportedSpecial);
        assert_eq!(
            parse_model_string("$undefined"),
            ModelString::UnsupportedSpecial
        );
        assert_eq!(
            parse_model_string("$Sreact.suspense"),
            ModelString::UnsupportedSpecial
        );
        // B/D/E 는 React 특수 값(Blob/Date/DEV eval)이지 hex row 참조가 아니다.
        assert_eq!(parse_model_string("$B1"), ModelString::UnsupportedSpecial);
        assert_eq!(parse_model_string("$D1"), ModelString::UnsupportedSpecial);
        assert_eq!(parse_model_string("$E1"), ModelString::UnsupportedSpecial);
        assert_eq!(
            parse_model_string("$C1"),
            ModelString::Reference {
                id: 0xC1,
                path: Vec::new(),
            }
        );
        assert_eq!(parse_model_string("$L"), ModelString::Malformed);
        assert_eq!(parse_model_string("$@"), ModelString::Malformed);
        assert_eq!(
            parse_model_string("$10000000000000000"),
            ModelString::Malformed
        );
    }

    #[test]
    fn every_truncated_prefix_and_malformed_buffer_returns_an_error_without_panicking() {
        let valid = format!(
            "1:{}\n",
            serde_json::json!({
                "articleId": "9000001",
                "slides": [{"src": "https://cdn.example/1.webp"}],
            })
        );
        let valid_bytes = valid.as_bytes();
        for prefix in 0..valid_bytes.len() {
            assert!(
                decode_slide_sources(&valid_bytes[..prefix], 9_000_001).is_err(),
                "prefix of {prefix} bytes must not be accepted"
            );
        }
        assert!(decode_slide_sources(valid_bytes, 9_000_001).is_ok());

        let malformed: &[&[u8]] = &[
            b"",
            b"1:Tzz,x",
            b"1:T3,ab",
            b"1:Tff,abc",
            b"1:T1,\xff",
            b"1:T2,\xc3\x28",
            b"1:T1,a\n2:null\n",
            b"1:{\"articleId\":",
            b"not-a-row",
            b"1:null\n1:null\n",
            b"ffffffffffffffffffff:null\n",
            b"1:{\"bad\":}\n",
        ];
        for bytes in malformed {
            assert!(
                decode_slide_sources(bytes, 9_000_001).is_err(),
                "malformed buffer {bytes:?} must be rejected"
            );
        }
    }

    const LONG_KEY_BYTES: usize = 8 * 1024 * 1024;
    const LONG_KEY_CANDIDATES: usize = 4_000;

    fn long_key_article_buffer(
        article_id: u64,
        candidate_count: usize,
        matching_candidates: usize,
        leaf: &str,
    ) -> String {
        let mut candidates = Vec::with_capacity(candidate_count);
        for index in 0..candidate_count {
            let article_id_value = if index >= candidate_count - matching_candidates {
                article_id.to_string()
            } else {
                format!("other-{index}")
            };
            candidates.push(serde_json::json!({
                "articleId": article_id_value,
                "slides": [{"src": leaf}],
            }));
        }
        let mut map = serde_json::Map::new();
        map.insert("k".repeat(LONG_KEY_BYTES), Value::Array(candidates));
        format!("1:{}\n", Value::Object(map))
    }

    #[test]
    fn many_candidates_under_a_long_key_resolve_to_the_unique_article() {
        let article_id = 9_100_029;
        let leaf = "https://cdn.example/long-key-unique.webp";
        let buffer = long_key_article_buffer(article_id, LONG_KEY_CANDIDATES, 1, leaf);

        let sources = decode_slide_sources(buffer.as_bytes(), article_id)
            .expect("the unique matching Article under the long key");

        assert_eq!(sources, vec![leaf.to_string()]);
    }

    #[test]
    fn many_matching_candidates_under_a_long_key_are_all_counted() {
        let article_id = 9_100_030;
        let leaf = "https://cdn.example/long-key-many.webp";
        let buffer =
            long_key_article_buffer(article_id, LONG_KEY_CANDIDATES, LONG_KEY_CANDIDATES, leaf);

        let error = decode_slide_sources(buffer.as_bytes(), article_id)
            .expect_err("every candidate matches, so the Article is ambiguous");

        assert!(
            error
                .message
                .contains(&format!("{LONG_KEY_CANDIDATES} different matching objects")),
            "{}",
            error.message
        );
    }

    const ESCAPED_STRING_BYTES: usize = 4 * 1024 * 1024;
    const ESCAPED_CANDIDATES: usize = 4_000;

    #[test]
    fn many_candidates_sharing_a_long_escaped_string_do_not_clone_it() {
        let article_id = 9_100_034;
        let leaf = "https://cdn.example/escaped-string.webp";
        let escaped = format!("$${}", "x".repeat(ESCAPED_STRING_BYTES));
        let mut buffer = format!(
            "a:{}\n",
            serde_json::to_string(&escaped).expect("JSON escaped string row")
        );
        let mut candidates: Vec<Value> = (0..ESCAPED_CANDIDATES)
            .map(|_| serde_json::json!({"articleId": "$a", "slides": []}))
            .collect();
        candidates.push(serde_json::json!({
            "articleId": article_id.to_string(),
            "slides": [{"src": leaf}],
        }));
        buffer.push_str(&format!("1:{}\n", Value::Array(candidates)));

        let sources = decode_slide_sources(buffer.as_bytes(), article_id)
            .expect("the unique literal Article after shared escaped-string candidates");

        assert_eq!(sources, vec![leaf.to_string()]);
    }

    #[test]
    fn cached_reference_depths_within_limit_resolve_in_either_order() {
        let article_id = 9_100_031;
        let leaf = "https://cdn.example/cached-depth.webp";
        // 정확히 한도(64)와 같은 사슬이 두 순서 모두에서 통과해야 한다.
        let chain_length = 64u64;
        for order in [["$2", "$35"], ["$35", "$2"]] {
            let mut buffer = format!(
                concat!(
                    "1:{{\"articleId\":\"{article_id}\",",
                    "\"slides\":[{{\"src\":\"{first}\"}},{{\"src\":\"{second}\"}}]}}\n",
                ),
                article_id = article_id,
                first = order[0],
                second = order[1],
            );
            for row in 2..=chain_length {
                let next = format!("${:x}", row + 1);
                buffer.push_str(&format!(
                    "{:x}:{}\n",
                    row,
                    serde_json::to_string(&next).expect("JSON reference string")
                ));
            }
            buffer.push_str(&format!(
                "{:x}:{}\n",
                chain_length + 1,
                serde_json::to_string(leaf).expect("JSON leaf URL")
            ));

            let sources = decode_slide_sources(buffer.as_bytes(), article_id)
                .unwrap_or_else(|error| panic!("order {order:?} failed: {error:?}"));

            assert_eq!(
                sources,
                vec![leaf.to_string(), leaf.to_string()],
                "order {order:?}"
            );
        }
    }
}
