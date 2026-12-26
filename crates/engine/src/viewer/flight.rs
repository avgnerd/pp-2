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
//! 무관하고, `T` 행 길이는 UTF-8 바이트 수다. 참조는 요청한 **Article** 을
//! 판별하고 **Slide Sequence** 를 꺼내는 데 실제로 필요한 경로에서만 따라간다.
//! 따라서 관계없는 행의 미해결 참조나 순환은 오류가 아니다. 반면 참조 깊이
//! 한도를 넘거나 실제로 따라가는 경로에서 순환이 보이면 `SiteLayoutError` 로
//! 끝낸다. 해석 결과를 트리로 펼치지 않고 참조 위치마다 캐시하므로, 공유
//! 참조가 많은 입력도 결과 크기로 지수적으로 불어나지 않는다.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use crate::error::SiteLayoutError;

/// React 19.3.1 이 `<hex length>,<bytes>` 형태로 읽는 행 태그 15개.
const LENGTH_PREFIXED_TAGS: &[u8] = b"TAOobUSsLlGgMmV";

/// React 19.3.1 이 newline 태그로 소비하지만 JSON 모델이 아닌 행 태그들.
const SKIPPED_NEWLINE_TAGS: &[u8] = b"IHENDJWRrXxC";

/// React 19.3.1 이 newline 태그로 소비한 뒤 default JSON 모델로 읽는 문자들.
/// 명시적 dispatch case 가 없는 대문자 태그와 `#` 이다.
const TAGGED_JSON_NEWLINE_TAGS: &[u8] = b"#BFKPQYZ";

/// React 19.3.1 `parseModelString` 가 별도 case 로 처리하는 대문자 접두사.
/// 이 가운데 `B`(Blob)·`D`(Date)·`E`(DEV eval) 는 16진 숫자와 겹치므로
/// 일반 `$<id>` 참조보다 먼저 특수 값으로 분류해야 한다.
const SPECIAL_UPPERCASE_PREFIXES: &[u8] = b"STQWBKZINDPEYH";

/// 동시에 활성인 참조 해석 단계의 한도.
///
/// 실제 fixture 의 참조 사슬은 두세 단계뿐이라 넉넉하고, 악의적인 사슬은
/// 64 단계에서 멈춘다. 한도를 넘으면 성공으로 끝내지 않고 형식 오류를 낸다.
const MAX_REFERENCE_DEPTH: usize = 64;

fn layout_error(detail: impl Into<String>) -> SiteLayoutError {
    SiteLayoutError::new(format!(
        "The Slide Sequence could not be decoded from the viewer Flight payload: {}",
        detail.into()
    ))
}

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

/// JSON 값 하나의 위치. 같은 위치는 같은 객체 정체성이다.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PathSegment {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ValueId {
    row: u64,
    path: Vec<PathSegment>,
}

impl ValueId {
    fn root(row: u64) -> Self {
        Self {
            row,
            path: Vec::new(),
        }
    }

    fn child(&self, segment: PathSegment) -> Self {
        let mut path = self.path.clone();
        path.push(segment);
        Self {
            row: self.row,
            path,
        }
    }

    fn key(&self, key: &str) -> Self {
        self.child(PathSegment::Key(key.to_owned()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Raw(ValueId),
    EscapedString(String),
}

#[derive(Debug)]
struct RowSet {
    values: HashMap<u64, Value>,
    order: Vec<u64>,
    /// 실제 React `T` 행에서 온 순수 텍스트 행. 이 행의 문자열은 참조로
    /// 재해석하지 않는다.
    text_rows: HashSet<u64>,
    /// 기존 합성 fixture 처럼 `T` 행 내용 전체가 JSON 객체·배열이어서
    /// 모델로도 읽은 행. 후보 찾기는 일반 모델 행을 먼저 보고, 이것들은
    /// 일반 후보가 없을 때만 fallback 으로 본다.
    legacy_text_rows: HashSet<u64>,
}

impl RowSet {
    fn value_at(&self, origin: &ValueId) -> Option<&Value> {
        let mut value = self.values.get(&origin.row)?;
        for segment in &origin.path {
            value = match (value, segment) {
                (Value::Object(map), PathSegment::Key(key)) => map.get(key)?,
                (Value::Array(items), PathSegment::Index(index)) => items.get(*index)?,
                _ => return None,
            };
        }
        Some(value)
    }

    fn is_text_root(&self, origin: &ValueId) -> bool {
        origin.path.is_empty() && self.text_rows.contains(&origin.row)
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
        text_rows: HashSet::new(),
        legacy_text_rows: HashSet::new(),
    };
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
                insert_text_row(&mut rows, row_id, text)?;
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

        if SKIPPED_NEWLINE_TAGS.contains(&tag) {
            continue;
        }

        // React 의 default 경로는 명시적 case 가 없는 태그를 데이터의 첫
        // 바이트로 취급한다. newline 태그로 소비된 대문자·`#` 만 태그를 뺀
        // 나머지를 JSON 으로 읽는다.
        let json_bytes = if TAGGED_JSON_NEWLINE_TAGS.contains(&tag) {
            &buffer[tag_position + 1..newline]
        } else {
            &buffer[tag_position..newline]
        };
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
    Ok(rows)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn insert_model_row(rows: &mut RowSet, id: u64, value: Value) -> Result<(), SiteLayoutError> {
    if rows.values.contains_key(&id) {
        return Err(layout_error(format!(
            "Flight row id {id:x} is defined more than once"
        )));
    }
    rows.order.push(id);
    rows.values.insert(id, value);
    Ok(())
}

/// React 19.3.1 에서 `T` 는 JSON 이 아니라 UTF-8 텍스트 행이다. 다만
/// walking-skeleton 시절 합성 fixture(`viewer_html_for`)는 모델 JSON 객체를
/// `T` 행에 넣는다. 실제 텍스트 행(예: fixture 의 `<script>` 문자열)은 JSON
/// 객체·배열로 파싱되지 않으므로 텍스트 `String` 으로 보존하고, 전체가 JSON
/// 객체나 배열일 때만 기존 합성 fixture와 호환되도록 모델 행으로 읽는다.
fn insert_text_row(rows: &mut RowSet, id: u64, text: &str) -> Result<(), SiteLayoutError> {
    match serde_json::from_str::<Value>(text) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => {
            insert_model_row(rows, id, value)?;
            rows.legacy_text_rows.insert(id);
            Ok(())
        }
        _ => {
            insert_model_row(rows, id, Value::String(text.to_owned()))?;
            rows.text_rows.insert(id);
            Ok(())
        }
    }
}

/// 요청한 **Article** 의 **Slide Sequence** 원문 URL 들을 찾는다.
///
/// 반환값은 URL 검증 전의 문자열이다. URL 파싱과 스킴 검사는 `viewer.rs` 가
/// 기존 오류 메시지와 `slide_index` 계약을 지키며 수행한다.
pub(super) fn decode_slide_sources(
    buffer: &[u8],
    article_id: u64,
) -> Result<Vec<String>, SiteLayoutError> {
    let rows = parse_rows(buffer)?;
    let mut resolver = Resolver::new(rows);
    let candidates = resolver.find_article_candidates(article_id)?;
    match candidates.as_slice() {
        [] => Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} was not found in the viewer Flight payload"
        ))),
        [candidate] => resolver.extract_slide_sources(candidate, article_id),
        candidates => Err(SiteLayoutError::new(format!(
            "The Slide Sequence for Article {article_id} is ambiguous: {} different matching objects were found in the viewer Flight payload",
            candidates.len()
        ))),
    }
}

struct Resolver {
    rows: RowSet,
    /// 참조 문자열 위치별 해석 결과. 공유 참조가 많아도 한 번만 따라간다.
    cache: HashMap<ValueId, Target>,
}

impl Resolver {
    fn new(rows: RowSet) -> Self {
        Self {
            rows,
            cache: HashMap::new(),
        }
    }

    fn find_article_candidates(
        &mut self,
        article_id: u64,
    ) -> Result<Vec<ValueId>, SiteLayoutError> {
        let requested = article_id.to_string();
        let mut deferred_error = None;
        let normal_origins = self.article_object_origins(false);
        let candidates =
            self.probe_article_ids(normal_origins, &requested, article_id, &mut deferred_error);
        if !candidates.is_empty() {
            return Ok(candidates);
        }
        // 합성 fixture 호환: JSON 처럼 보이는 T 텍스트는 실제 모델 행이
        // 하나도 요청 Article 을 주지 않을 때만 후보로 본다. 정상 모델
        // Article 이 있으면 그 옆의 T 텍스트가 모호성을 만들지 않는다.
        let legacy_origins = self.article_object_origins(true);
        let candidates =
            self.probe_article_ids(legacy_origins, &requested, article_id, &mut deferred_error);
        if !candidates.is_empty() {
            return Ok(candidates);
        }
        if let Some(error) = deferred_error {
            return Err(error);
        }
        Ok(Vec::new())
    }

    fn probe_article_ids(
        &mut self,
        origins: Vec<ValueId>,
        requested: &str,
        article_id: u64,
        deferred_error: &mut Option<SiteLayoutError>,
    ) -> Vec<ValueId> {
        let mut candidates = Vec::new();
        for origin in origins {
            let article_id_origin = origin.key("articleId");
            match self.resolve_string_at(&article_id_origin) {
                Ok(value) if value == requested => candidates.push(origin),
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
                // 관계없는 객체의 articleId 가 풀리지 않거나 지원하지 않는
                // 특수 값이면 후보가 아닐 뿐 오류가 아니다.
                Err(_) => {}
            }
        }
        candidates
    }

    /// 모든 모델 행에서 `articleId` 키를 가진 객체 위치를 모은다.
    ///
    /// 같은 객체가 여러 참조로 보여도 raw JSON 안에는 한 위치만 있으므로
    /// 후보는 자연스럽게 한 번만 센다. 참조가 새 객체를 합성하지 않는다.
    fn article_object_origins(&self, legacy_text: bool) -> Vec<ValueId> {
        let mut origins = Vec::new();
        let mut path = Vec::new();
        for row_id in &self.rows.order {
            if self.rows.legacy_text_rows.contains(row_id) != legacy_text {
                continue;
            }
            let Some(value) = self.rows.values.get(row_id) else {
                continue;
            };
            collect_article_objects(*row_id, value, &mut path, &mut origins);
        }
        origins
    }

    fn extract_slide_sources(
        &mut self,
        article: &ValueId,
        article_id: u64,
    ) -> Result<Vec<String>, SiteLayoutError> {
        let slides_field = article.key("slides");
        if self.rows.value_at(&slides_field).is_none() {
            return Err(SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} has no \"slides\" array"
            )));
        }
        let slides_target = self.resolve_target_at(&slides_field).map_err(|error| {
            SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} could not be resolved: {error}"
            ))
        })?;
        let slides_origin = match slides_target {
            Target::Raw(origin) => match self.rows.value_at(&origin) {
                Some(Value::Array(_)) => origin,
                Some(_) => {
                    return Err(SiteLayoutError::new(format!(
                        "The Slide Sequence for Article {article_id} has a non-array \"slides\" value"
                    )));
                }
                None => {
                    return Err(layout_error(format!(
                        "the Slide Sequence for Article {article_id} points at missing value"
                    )));
                }
            },
            Target::EscapedString(_) => {
                return Err(SiteLayoutError::new(format!(
                    "The Slide Sequence for Article {article_id} has a non-array \"slides\" value"
                )));
            }
        };
        let slide_count = match self.rows.value_at(&slides_origin) {
            Some(Value::Array(items)) => items.len(),
            _ => 0,
        };
        if slide_count == 0 {
            return Err(SiteLayoutError::new(format!(
                "The Slide Sequence for Article {article_id} is empty"
            )));
        }

        let mut sources = Vec::with_capacity(slide_count);
        for index in 0..slide_count {
            let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let element_field = slides_origin.child(PathSegment::Index(index));
            let element = self.resolve_target_at(&element_field).map_err(|error| {
                SiteLayoutError::for_slide(
                    position,
                    format!(
                        "Slide Sequence entry {position} for Article {article_id} could not be resolved: {error}"
                    ),
                )
            })?;
            let element_origin = match element {
                Target::Raw(origin)
                    if matches!(self.rows.value_at(&origin), Some(Value::Object(_))) =>
                {
                    origin
                }
                _ => {
                    return Err(SiteLayoutError::for_slide(
                        position,
                        format!(
                            "Slide Sequence entry {position} for Article {article_id} has no string \"src\""
                        ),
                    ));
                }
            };
            let src_field = element_origin.key("src");
            if self.rows.value_at(&src_field).is_none() {
                return Err(SiteLayoutError::for_slide(
                    position,
                    format!(
                        "Slide Sequence entry {position} for Article {article_id} has no string \"src\""
                    ),
                ));
            }
            let src = self.resolve_string_at(&src_field).map_err(|error| {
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

    fn resolve_target_at(&mut self, origin: &ValueId) -> Result<Target, ResolveError> {
        if self.rows.is_text_root(origin) {
            return Ok(Target::Raw(origin.clone()));
        }
        let reference = match self.rows.value_at(origin) {
            Some(Value::String(text)) if text.starts_with('$') => Some(text.clone()),
            Some(_) => None,
            None => return Err(ResolveError::InvalidPath),
        };
        if let Some(reference) = reference {
            let mut stack = Vec::new();
            self.resolve_model_string(&reference, origin, &mut stack)
        } else {
            Ok(Target::Raw(origin.clone()))
        }
    }

    fn resolve_string_at(&mut self, origin: &ValueId) -> Result<String, ResolveError> {
        let raw = self
            .rows
            .value_at(origin)
            .ok_or(ResolveError::InvalidPath)?;
        let Value::String(text) = raw else {
            return Err(ResolveError::ExpectedString);
        };
        let text = text.clone();
        if self.rows.is_text_root(origin) || !text.starts_with('$') {
            return Ok(text);
        }
        let mut stack = Vec::new();
        let target = self.resolve_model_string(&text, origin, &mut stack)?;
        match target {
            Target::EscapedString(value) => Ok(value),
            Target::Raw(origin) => match self.rows.value_at(&origin) {
                Some(Value::String(value))
                    if self.rows.is_text_root(&origin) || !value.starts_with('$') =>
                {
                    Ok(value.clone())
                }
                Some(_) => Err(ResolveError::ExpectedString),
                None => Err(ResolveError::InvalidPath),
            },
        }
    }

    fn resolve_model_string(
        &mut self,
        value: &str,
        origin: &ValueId,
        stack: &mut Vec<ValueId>,
    ) -> Result<Target, ResolveError> {
        match parse_model_string(value) {
            ModelString::Escaped(escaped) => Ok(Target::EscapedString(escaped.to_owned())),
            ModelString::Reference { id, path } => self.resolve_reference(id, &path, origin, stack),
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
        reference_origin: &ValueId,
        stack: &mut Vec<ValueId>,
    ) -> Result<Target, ResolveError> {
        if stack.iter().any(|entry| entry == reference_origin) {
            return Err(ResolveError::Cycle);
        }
        if stack.len() >= MAX_REFERENCE_DEPTH {
            return Err(ResolveError::DepthExceeded);
        }
        if let Some(cached) = self.cache.get(reference_origin) {
            return Ok(cached.clone());
        }
        if !self.rows.values.contains_key(&target_id) {
            return Err(ResolveError::MissingRow(target_id));
        }
        stack.push(reference_origin.clone());
        let result = self.resolve_at(Target::Raw(ValueId::root(target_id)), path, stack);
        stack.pop();
        if let Ok(target) = &result {
            self.cache.insert(reference_origin.clone(), target.clone());
        }
        result
    }

    fn resolve_at(
        &mut self,
        mut target: Target,
        mut segments: &[&str],
        stack: &mut Vec<ValueId>,
    ) -> Result<Target, ResolveError> {
        loop {
            match target {
                Target::EscapedString(text) => {
                    if segments.is_empty() {
                        return Ok(Target::EscapedString(text));
                    }
                    return Err(ResolveError::InvalidPath);
                }
                Target::Raw(origin) => {
                    if self.rows.is_text_root(&origin) {
                        if segments.is_empty() {
                            return Ok(Target::Raw(origin));
                        }
                        return Err(ResolveError::InvalidPath);
                    }
                    let reference = match self.rows.value_at(&origin) {
                        Some(Value::String(text)) if text.starts_with('$') => Some(text.clone()),
                        Some(_) => None,
                        None => return Err(ResolveError::InvalidPath),
                    };
                    if let Some(reference) = reference {
                        target = self.resolve_model_string(&reference, &origin, stack)?;
                        continue;
                    }
                    if segments.is_empty() {
                        return Ok(Target::Raw(origin));
                    }
                    let segment = segments[0];
                    let next = {
                        let raw = self
                            .rows
                            .value_at(&origin)
                            .ok_or(ResolveError::InvalidPath)?;
                        match raw {
                            Value::Object(map) => map
                                .get(segment)
                                .map(|_| origin.child(PathSegment::Key(segment.to_owned()))),
                            Value::Array(items) => parse_array_index(segment).and_then(|index| {
                                (index < items.len())
                                    .then(|| origin.child(PathSegment::Index(index)))
                            }),
                            _ => None,
                        }
                    }
                    .ok_or(ResolveError::InvalidPath)?;
                    target = Target::Raw(next);
                    segments = &segments[1..];
                }
            }
        }
    }
}

fn collect_article_objects(
    row_id: u64,
    value: &Value,
    path: &mut Vec<PathSegment>,
    origins: &mut Vec<ValueId>,
) {
    match value {
        Value::Object(map) => {
            if map.contains_key("articleId") {
                origins.push(ValueId {
                    row: row_id,
                    path: path.clone(),
                });
            }
            for (key, child) in map {
                path.push(PathSegment::Key(key.clone()));
                collect_article_objects(row_id, child, path, origins);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(PathSegment::Index(index));
                collect_article_objects(row_id, child, path, origins);
                path.pop();
            }
        }
        _ => {}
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

    #[test]
    fn raw_t_text_rows_are_kept_as_strings_and_synthetic_json_t_rows_as_models() {
        // 선행 0 이 있는 row id 와 길이도 React 처럼 받는다.
        let raw_text = b"0001:T00000000000000000005,hello";
        let rows = parse_rows(raw_text).expect("T text row");
        assert_eq!(
            rows.value_at(&ValueId::root(1)),
            Some(&Value::String("hello".to_string()))
        );
        assert!(!rows.legacy_text_rows.contains(&1));

        // React 바이트 파서처럼 빈 길이 prefix 는 0바이트 T 행이다.
        let rows = parse_rows(b"1:T,").expect("zero-byte T row");
        assert_eq!(
            rows.value_at(&ValueId::root(1)),
            Some(&Value::String(String::new()))
        );

        // T 행의 텍스트는 `$` 로 시작해도 참조가 아니라 그대로 문자열이다.
        let rows = parse_rows(b"2:T5,$$foo").expect("T text starting with dollars");
        let mut resolver = Resolver::new(rows);
        assert_eq!(
            resolver
                .resolve_string_at(&ValueId::root(2))
                .expect("literal T text"),
            "$$foo"
        );
        assert_eq!(
            resolver
                .resolve_target_at(&ValueId::root(2))
                .expect("literal T text target"),
            Target::Raw(ValueId::root(2))
        );
        // 기존 합성 fixture 처럼 T 행 내용 전체가 JSON 객체이면 모델로도 읽는다.
        let payload = "{\"articleId\":\"9000001\",\"slides\":[]}";
        let row = format!("1:T{:x},{}", payload.len(), payload);
        let rows = parse_rows(row.as_bytes()).expect("synthetic T model row");
        assert!(matches!(
            rows.value_at(&ValueId::root(1)),
            Some(Value::Object(map)) if map.contains_key("articleId")
        ));
        assert!(rows.legacy_text_rows.contains(&1));
    }
}
