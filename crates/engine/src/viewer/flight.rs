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

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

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

/// 부모 경로를 공유하는 경로 노드. 후보가 많아도 상위 키를 다시 복제하지 않는다.
#[derive(Debug)]
struct PathNode {
    parent: Option<Rc<PathNode>>,
    segment: PathSegment,
    len: usize,
    hash: u64,
}

#[derive(Clone, Debug)]
struct ValueId {
    row: u64,
    path: Option<Rc<PathNode>>,
}

impl ValueId {
    fn root(row: u64) -> Self {
        Self { row, path: None }
    }

    fn child(&self, segment: PathSegment) -> Self {
        Self {
            row: self.row,
            path: extend_path(&self.path, segment),
        }
    }

    fn key(&self, key: &str) -> Self {
        self.child(PathSegment::Key(key.to_owned()))
    }
}

fn extend_path(parent: &Option<Rc<PathNode>>, segment: PathSegment) -> Option<Rc<PathNode>> {
    let (parent_hash, len) = parent
        .as_ref()
        .map_or((0, 1), |node| (node.hash, node.len + 1));
    let mut hasher = DefaultHasher::new();
    parent_hash.hash(&mut hasher);
    len.hash(&mut hasher);
    segment.hash(&mut hasher);
    Some(Rc::new(PathNode {
        parent: parent.clone(),
        segment,
        len,
        hash: hasher.finish(),
    }))
}

impl PartialEq for ValueId {
    fn eq(&self, other: &Self) -> bool {
        self.row == other.row && paths_equal(self.path.as_deref(), other.path.as_deref())
    }
}

impl Eq for ValueId {}

impl Hash for ValueId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.row.hash(state);
        match &self.path {
            Some(path) => {
                path.len.hash(state);
                path.hash.hash(state);
            }
            None => 0usize.hash(state),
        }
    }
}

fn paths_equal(mut left: Option<&PathNode>, mut right: Option<&PathNode>) -> bool {
    loop {
        match (left, right) {
            (None, None) => return true,
            (Some(left_node), Some(right_node)) => {
                if std::ptr::eq(left_node, right_node) {
                    return true;
                }
                if left_node.len != right_node.len
                    || left_node.hash != right_node.hash
                    || left_node.segment != right_node.segment
                {
                    return false;
                }
                left = left_node.parent.as_deref();
                right = right_node.parent.as_deref();
            }
            _ => return false,
        }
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
    /// JSON 모델 행 id. 후보 탐색은 이 순서만 훑는다.
    order: Vec<u64>,
    /// React `T` 행에서 온 텍스트 행. 이 행의 문자열은 참조로 재해석하지 않는다.
    text_rows: HashSet<u64>,
}

impl RowSet {
    fn value_at(&self, origin: &ValueId) -> Option<&Value> {
        let mut path = Vec::new();
        let mut node = origin.path.as_deref();
        while let Some(current) = node {
            path.push(current);
            node = current.parent.as_deref();
        }
        let mut value = self.values.get(&origin.row)?;
        for node in path.into_iter().rev() {
            value = match (value, &node.segment) {
                (Value::Object(map), PathSegment::Key(key)) => map.get(key)?,
                (Value::Array(items), PathSegment::Index(index)) => items.get(*index)?,
                _ => return None,
            };
        }
        Some(value)
    }

    fn is_text_root(&self, origin: &ValueId) -> bool {
        origin.path.is_none() && self.text_rows.contains(&origin.row)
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

/// React 19.3.1 에서 `T` 는 JSON 이 아니라 UTF-8 텍스트 행이다. 내용이 JSON
/// 처럼 보여도 JSON 파싱 대상이 아니므로 언제나 글자 그대로 보존한다.
fn insert_text_row(rows: &mut RowSet, id: u64, text: &str) -> Result<(), SiteLayoutError> {
    insert_row(rows, id, Value::String(text.to_owned()))?;
    rows.text_rows.insert(id);
    Ok(())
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
    cache: HashMap<ValueId, CachedTarget>,
}

#[derive(Clone, Debug)]
struct CachedTarget {
    target: Target,
    /// 이 참조 위치에서 해석을 시작했을 때 동시에 활성인 참조 수의 최댓값.
    depth: usize,
}

#[derive(Default)]
struct Resolution {
    stack: Vec<ValueId>,
    /// 현재 해석에서 도달한 가장 깊은 활성 참조 수. 캐시가 대신한 하위 사슬의
    /// 깊이도 함께 더해 계산한다.
    peak_depth: usize,
}

enum ArticleProbe {
    LiteralMatch(ValueId),
    Reference {
        object: ValueId,
        field: ValueId,
        reference: String,
    },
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
        let mut probes = Vec::new();
        for row_id in &self.rows.order {
            let Some(value) = self.rows.values.get(row_id) else {
                continue;
            };
            collect_article_probes(*row_id, value, &None, &requested, &mut probes);
        }

        let mut candidates = Vec::new();
        let mut deferred_error: Option<SiteLayoutError> = None;
        for probe in probes {
            match probe {
                ArticleProbe::LiteralMatch(origin) => candidates.push(origin),
                ArticleProbe::Reference {
                    object,
                    field,
                    reference,
                } => match self.resolve_reference_string(&field, &reference) {
                    Ok(value) if value == requested => candidates.push(object),
                    Ok(_) => {}
                    Err(ResolveError::Cycle) => {
                        if deferred_error.is_none() {
                            deferred_error = Some(layout_error(format!(
                                "a reference cycle was found while resolving an articleId for Article {article_id}"
                            )));
                        }
                    }
                    Err(ResolveError::DepthExceeded) => {
                        if deferred_error.is_none() {
                            deferred_error = Some(layout_error(format!(
                                "the reference depth limit of {MAX_REFERENCE_DEPTH} was exceeded while resolving an articleId for Article {article_id}"
                            )));
                        }
                    }
                    // 관계없는 객체의 articleId 가 풀리지 않거나 지원하지 않는
                    // 특수 값이면 후보가 아닐 뿐 오류가 아니다.
                    Err(_) => {}
                },
            }
        }
        if candidates.is_empty() {
            if let Some(error) = deferred_error {
                return Err(error);
            }
        }
        Ok(candidates)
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
        let slides_target = self.resolve_origin(&slides_field).map_err(|error| {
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
            let element = self.resolve_origin(&element_field).map_err(|error| {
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

    /// 값 하나를 해석한다. `$` 문자열이면 끝까지 따라가고, 경로가 있으면 그
    /// 대상을 경로로 내려간다. 참조 해석 규칙은 [`Resolver::resolve_at`] 한
    /// 곳에만 있다.
    fn resolve_origin(&mut self, origin: &ValueId) -> Result<Target, ResolveError> {
        let mut resolution = Resolution::default();
        let target = self.resolve_at(Target::Raw(origin.clone()), &[], &mut resolution)?;
        debug_assert!(resolution.stack.is_empty());
        Ok(target)
    }

    /// 이미 꺼내 둔 참조 문자열 하나를 같은 문서 안에서 해석한다.
    fn resolve_reference_string(
        &mut self,
        origin: &ValueId,
        reference: &str,
    ) -> Result<String, ResolveError> {
        let mut resolution = Resolution::default();
        let target = self.resolve_model_string(reference, origin, &mut resolution)?;
        debug_assert!(resolution.stack.is_empty());
        self.target_to_string(target)
    }

    fn target_to_string(&self, target: Target) -> Result<String, ResolveError> {
        match target {
            Target::EscapedString(value) => Ok(value),
            Target::Raw(origin) => match self.rows.value_at(&origin) {
                Some(Value::String(value)) => Ok(value.clone()),
                Some(_) => Err(ResolveError::ExpectedString),
                None => Err(ResolveError::InvalidPath),
            },
        }
    }

    /// 해석된 대상이 문자열일 때만 그 글자를 꺼낸다.
    fn resolve_string_at(&mut self, origin: &ValueId) -> Result<String, ResolveError> {
        let target = self.resolve_origin(origin)?;
        self.target_to_string(target)
    }

    fn resolve_model_string(
        &mut self,
        value: &str,
        origin: &ValueId,
        resolution: &mut Resolution,
    ) -> Result<Target, ResolveError> {
        match parse_model_string(value) {
            ModelString::Escaped(escaped) => Ok(Target::EscapedString(escaped.to_owned())),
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
        reference_origin: &ValueId,
        resolution: &mut Resolution,
    ) -> Result<Target, ResolveError> {
        if resolution
            .stack
            .iter()
            .any(|entry| entry == reference_origin)
        {
            return Err(ResolveError::Cycle);
        }
        let base = resolution.stack.len();
        if let Some(cached) = self.cache.get(reference_origin) {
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
        if !self.rows.values.contains_key(&target_id) {
            return Err(ResolveError::MissingRow(target_id));
        }

        let outer_peak = resolution.peak_depth;
        resolution.stack.push(reference_origin.clone());
        resolution.peak_depth = resolution.stack.len();
        let result = self.resolve_at(Target::Raw(ValueId::root(target_id)), path, resolution);
        resolution.stack.pop();
        let local_peak = resolution.peak_depth;
        resolution.peak_depth = outer_peak.max(local_peak);
        let target = result?;
        let depth = local_peak - base;
        debug_assert!(depth >= 1);
        debug_assert!(base + depth <= MAX_REFERENCE_DEPTH);
        self.cache.insert(
            reference_origin.clone(),
            CachedTarget {
                target: target.clone(),
                depth,
            },
        );
        Ok(target)
    }

    fn resolve_at(
        &mut self,
        mut target: Target,
        mut segments: &[&str],
        resolution: &mut Resolution,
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
                        target = self.resolve_model_string(&reference, &origin, resolution)?;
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

fn collect_article_probes(
    row_id: u64,
    value: &Value,
    path: &Option<Rc<PathNode>>,
    requested: &str,
    probes: &mut Vec<ArticleProbe>,
) {
    match value {
        Value::Object(map) => {
            if let Some(article_id) = map.get("articleId").and_then(Value::as_str) {
                let object = ValueId {
                    row: row_id,
                    path: path.clone(),
                };
                if article_id == requested {
                    probes.push(ArticleProbe::LiteralMatch(object));
                } else if article_id.starts_with('$') {
                    let field = object.key("articleId");
                    probes.push(ArticleProbe::Reference {
                        object,
                        field,
                        reference: article_id.to_owned(),
                    });
                }
            }
            for (key, child) in map {
                if matches!(child, Value::Object(_) | Value::Array(_)) {
                    let child_path = extend_path(path, PathSegment::Key(key.clone()));
                    collect_article_probes(row_id, child, &child_path, requested, probes);
                }
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                if matches!(child, Value::Object(_) | Value::Array(_)) {
                    let child_path = extend_path(path, PathSegment::Index(index));
                    collect_article_probes(row_id, child, &child_path, requested, probes);
                }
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
