//! Windows에서 안전한 출력 이름 템플릿.
//!
//! 디스크와 SQLite를 모르는 순수 계산 모듈이다. 템플릿 문법 검사, 토큰 값
//! 정리, UTF-16 길이 예산에 맞춘 grapheme 단위 줄이기, 충돌 접미사 순서,
//! 재시작 뒤 기록된 최종 경로의 소유 확인을 모두 여기서 정한다. 저장 검증,
//! 미리보기, 실제 공개는 같은 계산을 쓴다.

use std::path::{Path, PathBuf};

use unicode_segmentation::UnicodeSegmentation;
use url::Url;

use crate::error::{EngineError, ErrorCode};
use crate::model::{ArticleMetadata, Language, TagRef};

/// 기본 저장 경로 이름 규칙.
pub(crate) const DEFAULT_OUTPUT_TEMPLATE: &str = "[{artist}] {title} ({id})";

/// **Slide** staging 폴더를 담는 download root 아래 이름.
pub(crate) const STAGING_PARENT_NAME: &str = ".hentaipaw-staging";

const MAX_SEGMENT_UTF16: usize = 255;
const MAX_ABSOLUTE_PATH_UTF16: usize = 240;

/// 10자리 슬라이드 번호 + `.` + 최대 10자 확장자. 최종 폴더 안에서 가장 긴
/// 파일 이름의 UTF-16 길이(21)를 나타내는 대표 이름이다.
const LONGEST_FINAL_FILE_NAME: &str = "0000000000.xxxxxxxxxx";
const ARCHIVE_PART_SUFFIX: &str = ".cbz.part";
const PART_SUFFIX: &str = ".part";
const BACKUP_SUFFIX: &str = ".hentaipaw-backup";
const BACKUP_ARCHIVE_SUFFIX: &str = ".hentaipaw-backup.cbz";
const JOB_ID_PREFIX: &str = "job-";
const STAGING_RANDOM_HEX_DIGITS: usize = 32;
const FORBIDDEN_VALUE_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
const PREVIEW_EXAMPLE_ID: u64 = 984_195;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Id,
    Title,
    Artist,
    Group,
    Parody,
    Character,
    Language,
    Category,
}

impl Token {
    const TRUNCATABLE: [Token; 6] = [
        Token::Artist,
        Token::Group,
        Token::Parody,
        Token::Character,
        Token::Language,
        Token::Category,
    ];

    fn parse(name: &str) -> Option<Self> {
        match name {
            "id" => Some(Self::Id),
            "title" => Some(Self::Title),
            "artist" => Some(Self::Artist),
            "group" => Some(Self::Group),
            "parody" => Some(Self::Parody),
            "character" => Some(Self::Character),
            "language" => Some(Self::Language),
            "category" => Some(Self::Category),
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Id => 0,
            Self::Title => 1,
            Self::Artist => 2,
            Self::Group => 3,
            Self::Parody => 4,
            Self::Character => 5,
            Self::Language => 6,
            Self::Category => 7,
        }
    }
}

#[derive(Debug, Clone)]
enum Part {
    Literal(String),
    Token(Token),
}

#[derive(Debug, Clone)]
struct ParsedTemplate {
    segments: Vec<Vec<Part>>,
}

impl ParsedTemplate {
    fn uses(&self, token: Token) -> bool {
        self.segments
            .iter()
            .flatten()
            .any(|part| matches!(part, Part::Token(used) if *used == token))
    }
}

#[derive(Debug, Clone)]
struct TokenValues {
    values: [String; 8],
}

impl TokenValues {
    fn from_metadata(metadata: &ArticleMetadata) -> Self {
        let mut values: [String; 8] = std::array::from_fn(|_| String::new());
        values[Token::Id.index()] = metadata.article_id.to_string();
        values[Token::Title.index()] = sanitize_value(&metadata.title);
        let artist_names = if metadata.artists.is_empty() {
            &metadata.groups
        } else {
            &metadata.artists
        };
        values[Token::Artist.index()] = sanitize_value(&format_names(artist_names, "명"));
        values[Token::Group.index()] = sanitize_value(&format_names(&metadata.groups, "명"));
        values[Token::Parody.index()] = sanitize_value(&format_names(&metadata.parodies, "개"));
        values[Token::Character.index()] =
            sanitize_value(&format_names(&metadata.characters, "명"));
        values[Token::Language.index()] = sanitize_value(language_name(&metadata.language));
        values[Token::Category.index()] = sanitize_value(
            metadata
                .category
                .as_ref()
                .map_or("Unknown", |category| category.name.as_str()),
        );
        Self { values }
    }

    /// 모든 줄일 수 있는 값을 0으로 두고 `{id}`만 실제 값으로 남긴다.
    fn minimal_for_id(article_id: u64) -> Self {
        let mut values: [String; 8] = std::array::from_fn(|_| String::new());
        values[Token::Id.index()] = article_id.to_string();
        Self { values }
    }

    fn get(&self, token: Token) -> &str {
        &self.values[token.index()]
    }

    fn get_mut(&mut self, token: Token) -> &mut String {
        &mut self.values[token.index()]
    }
}

fn template_unknown_token_error() -> EngineError {
    EngineError::new(
        ErrorCode::OutputTemplateUnknownToken,
        "The output template contains an unknown token or an unmatched brace.",
    )
}

fn template_invalid_path_error(message: &'static str) -> EngineError {
    EngineError::new(ErrorCode::OutputTemplateInvalidPath, message)
}

fn output_path_too_long_error() -> EngineError {
    EngineError::new(
        ErrorCode::OutputPathTooLong,
        "The output path is too long: every absolute path must stay within 240 UTF-16 code units and every path segment within 255 UTF-16 code units.",
    )
}

/// 템플릿 문법만 검사한다.
pub(crate) fn validate_output_template(template: &str) -> Result<(), EngineError> {
    parse_template(template).map(|_| ())
}

fn parse_template(template: &str) -> Result<ParsedTemplate, EngineError> {
    if template.is_empty() {
        return Err(template_invalid_path_error(
            "The output template must not be empty.",
        ));
    }
    let mut segments: Vec<Vec<Part>> = Vec::new();
    let mut current: Vec<Part> = Vec::new();
    let mut literal = String::new();
    let mut cursor = 0usize;
    while cursor < template.len() {
        let character = template[cursor..]
            .chars()
            .next()
            .expect("cursor always sits on a character boundary");
        match character {
            '{' => {
                let rest = &template[cursor + 1..];
                let Some(close) = rest.find('}') else {
                    return Err(template_unknown_token_error());
                };
                let Some(token) = Token::parse(&rest[..close]) else {
                    return Err(template_unknown_token_error());
                };
                if !literal.is_empty() {
                    current.push(Part::Literal(std::mem::take(&mut literal)));
                }
                current.push(Part::Token(token));
                cursor += 1 + close + 1;
            }
            '}' => return Err(template_unknown_token_error()),
            '/' => {
                if !literal.is_empty() {
                    current.push(Part::Literal(std::mem::take(&mut literal)));
                }
                segments.push(std::mem::take(&mut current));
                cursor += 1;
            }
            other => {
                if other.is_control() || FORBIDDEN_VALUE_CHARS.contains(&other) {
                    return Err(template_invalid_path_error(
                        "The output template contains a forbidden character, a control character, or a drive prefix.",
                    ));
                }
                literal.push(other);
                cursor += other.len_utf8();
            }
        }
    }
    if !literal.is_empty() {
        current.push(Part::Literal(literal));
    }
    segments.push(current);

    for segment in &segments {
        if segment.is_empty() {
            return Err(template_invalid_path_error(
                "The output template contains an empty path segment.",
            ));
        }
        if let [Part::Literal(text)] = segment.as_slice() {
            if text == "." || text == ".." {
                return Err(template_invalid_path_error(
                    "The output template must not contain a . or .. path segment.",
                ));
            }
        }
    }
    Ok(ParsedTemplate { segments })
}

fn format_names(names: &[TagRef], unit: &str) -> String {
    match names {
        [] => "Unknown".to_string(),
        [only] => only.name.clone(),
        [first, second] => format!("{}, {}", first.name, second.name),
        [first, second, rest @ ..] => {
            format!("{}, {} 외 {}{}", first.name, second.name, rest.len(), unit)
        }
    }
}

fn language_name(language: &Language) -> &str {
    match language {
        Language::Mapped { name, .. } | Language::Unrecognized { name } => name,
        Language::Missing => "Unknown",
    }
}

fn sanitize_value(value: &str) -> String {
    value
        .chars()
        .filter_map(|character| {
            if character.is_control() {
                None
            } else if FORBIDDEN_VALUE_CHARS.contains(&character) {
                Some('_')
            } else {
                Some(character)
            }
        })
        .collect()
}

fn normalize_segment(raw: &str) -> String {
    let mut trimmed = raw.trim();
    loop {
        let next = trimmed.trim_end_matches('.').trim_end();
        if next.len() == trimmed.len() {
            break;
        }
        trimmed = next;
    }
    let base = if trimmed.is_empty() { "_" } else { trimmed };
    let lower = base.to_lowercase();
    if lower == STAGING_PARENT_NAME || is_reserved_device_name(&lower) {
        format!("_{base}")
    } else {
        base.to_string()
    }
}

fn is_reserved_device_name(lowercase: &str) -> bool {
    let stem = lowercase.split('.').next().unwrap_or(lowercase).trim_end();
    if matches!(stem, "con" | "prn" | "aux" | "nul") {
        return true;
    }
    ["com", "lpt"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            let mut chars = suffix.chars();
            matches!(chars.next(), Some('1'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
    })
}

fn build_segments(parsed: &ParsedTemplate, values: &TokenValues, suffix: &str) -> Vec<String> {
    let last = parsed.segments.len() - 1;
    parsed
        .segments
        .iter()
        .enumerate()
        .map(|(index, parts)| {
            let mut raw = String::new();
            for part in parts {
                match part {
                    Part::Literal(text) => raw.push_str(text),
                    Part::Token(token) => raw.push_str(values.get(*token)),
                }
            }
            let mut segment = normalize_segment(&raw);
            if index == last {
                segment.push_str(suffix);
            }
            segment
        })
        .collect()
}

fn utf16_units(value: &str) -> usize {
    value.encode_utf16().count()
}

fn path_units(path: &Path) -> usize {
    path.to_string_lossy().encode_utf16().count()
}

fn join_segments(download_root: &Path, segments: &[String]) -> PathBuf {
    let mut path = download_root.to_path_buf();
    for segment in segments {
        path.push(segment);
    }
    path
}

fn archive_part_path(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_os_string();
    name.push(ARCHIVE_PART_SUFFIX);
    PathBuf::from(name)
}

/// 최종 폴더와 같은 위치에서 같은 이름을 쓰는 `.cbz` 파일 경로.
pub(crate) fn archive_path(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_os_string();
    name.push(".cbz");
    PathBuf::from(name)
}

/// 교체 전 이전 결과물 폴더를 잠시 옮겨 둘 같은 위치의 백업 경로.
pub(crate) fn backup_folder_path(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_os_string();
    name.push(BACKUP_SUFFIX);
    PathBuf::from(name)
}

/// 교체 전 이전 `.cbz`를 잠시 옮겨 둘 같은 위치의 백업 경로.
pub(crate) fn backup_archive_path(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_os_string();
    name.push(BACKUP_ARCHIVE_SUFFIX);
    PathBuf::from(name)
}

/// 새 예산 안에서 교체 백업 이름과 그 안의 가장 긴 파일 이름까지 들어가는지.
pub(crate) fn replacement_backup_paths_fit(folder: &Path) -> bool {
    path_units(&backup_folder_path(folder).join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16
        && path_units(&backup_archive_path(folder)) <= MAX_ABSOLUTE_PATH_UTF16
}

/// 가장 불리한 조건의 staging `.part` 경로다. 작업 id는 SQLite rowid의 최댓값,
/// 무작위 이름은 32자리 16진수, 파일 이름은 가장 긴 **Slide** 파일 이름이다.
/// 이보다 긴 작업 id나 파일 이름은 존재할 수 없으므로, 이 경로조차 예산을
/// 넘으면 어떤 작업도 저장할 수 없는 조합이다.
fn staging_budget_path(download_root: &Path) -> PathBuf {
    let job_id = format!("{JOB_ID_PREFIX}{}", i64::MAX);
    let random = "0".repeat(STAGING_RANDOM_HEX_DIGITS);
    let staging = download_root
        .join(STAGING_PARENT_NAME)
        .join(format!("{job_id}-{random}"));
    let mut part = staging.join(LONGEST_FINAL_FILE_NAME).into_os_string();
    part.push(PART_SUFFIX);
    PathBuf::from(part)
}

fn staging_path_fits(download_root: &Path) -> bool {
    path_units(&staging_budget_path(download_root)) <= MAX_ABSOLUTE_PATH_UTF16
}

fn path_fits(download_root: &Path, segments: &[String]) -> bool {
    path_fits_with_backup_budget(download_root, segments, true)
}

fn path_fits_with_backup_budget(
    download_root: &Path,
    segments: &[String],
    require_backup_budget: bool,
) -> bool {
    if segments
        .iter()
        .any(|segment| utf16_units(segment) > MAX_SEGMENT_UTF16)
    {
        return false;
    }
    let folder = join_segments(download_root, segments);
    if path_units(&folder.join(LONGEST_FINAL_FILE_NAME)) > MAX_ABSOLUTE_PATH_UTF16 {
        return false;
    }
    if path_units(&archive_part_path(&folder)) > MAX_ABSOLUTE_PATH_UTF16 {
        return false;
    }
    if !require_backup_budget {
        return true;
    }
    path_units(&backup_folder_path(&folder).join(LONGEST_FINAL_FILE_NAME))
        <= MAX_ABSOLUTE_PATH_UTF16
        && path_units(&backup_archive_path(&folder)) <= MAX_ABSOLUTE_PATH_UTF16
}

fn drop_last_grapheme(value: &mut String) {
    if let Some((index, _)) = value.grapheme_indices(true).next_back() {
        value.truncate(index);
    }
}

fn resolve_with_values(
    download_root: &Path,
    parsed: &ParsedTemplate,
    suffix: &str,
    values: &TokenValues,
) -> PathBuf {
    resolve_with_values_and_budget(download_root, parsed, suffix, values, true)
}

fn resolve_with_values_and_budget(
    download_root: &Path,
    parsed: &ParsedTemplate,
    suffix: &str,
    values: &TokenValues,
    require_backup_budget: bool,
) -> PathBuf {
    let mut values = values.clone();
    loop {
        let segments = build_segments(parsed, &values, suffix);
        if path_fits_with_backup_budget(download_root, &segments, require_backup_budget) {
            return join_segments(download_root, &segments);
        }
        if parsed.uses(Token::Title) && !values.get(Token::Title).is_empty() {
            drop_last_grapheme(values.get_mut(Token::Title));
            continue;
        }
        let mut longest: Option<Token> = None;
        let mut longest_units = 0usize;
        for token in Token::TRUNCATABLE {
            if !parsed.uses(token) {
                continue;
            }
            let units = utf16_units(values.get(token));
            if units > 0 && units > longest_units {
                longest = Some(token);
                longest_units = units;
            }
        }
        let Some(token) = longest else {
            return join_segments(download_root, &segments);
        };
        drop_last_grapheme(values.get_mut(token));
    }
}

/// 저장 폴더와 템플릿 조합이 어떤 작품 정보에서도 10번 길이 조건을 지킬 수
/// 있는지 검사한다. `{id}`와 충돌 접미사는 저장 가능한 가장 긴 값으로 본다.
pub(crate) fn validate_output_path_budget(
    download_root: &Path,
    template: &str,
) -> Result<(), EngineError> {
    let parsed = parse_template(template)?;
    let largest_id = i64::MAX as u64;
    let minimal = TokenValues::minimal_for_id(largest_id);
    let suffix = if parsed.uses(Token::Id) {
        // ` (2)`…` (9999)` 중 가장 긴 것: 번호 9999는 attempt 9998이다.
        suffix_for_attempt(true, largest_id, 9998)
    } else {
        // ` ({id})`…` ({id}) (9999)` 중 가장 긴 것.
        suffix_for_attempt(false, largest_id, 9999)
    };
    if !staging_path_fits(download_root)
        || !path_fits(download_root, &build_segments(&parsed, &minimal, &suffix))
    {
        return Err(output_path_too_long_error());
    }
    Ok(())
}

/// `attempt`번째(0부터) 시도에 마지막 구간에 붙일 접미사.
///
/// 템플릿에 `{id}`가 있으면 `""`, ` (2)`, ` (3)`…, 없으면 `""`, ` ({id})`,
/// ` ({id}) (2)`, ` ({id}) (3)`…이다.
fn suffix_for_attempt(template_uses_id: bool, article_id: u64, attempt: u64) -> String {
    if attempt == 0 {
        return String::new();
    }
    if template_uses_id {
        format!(" ({})", attempt.saturating_add(1))
    } else if attempt == 1 {
        format!(" ({article_id})")
    } else {
        format!(" ({article_id}) ({attempt})")
    }
}

/// 충돌 접미사 없이 실제 공개와 같은 계산으로 최종 폴더 경로를 구한다.
pub(crate) fn resolve_output_folder(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
) -> Result<PathBuf, EngineError> {
    resolve_output_folder_attempt(download_root, template, metadata, 0)
}

/// `attempt`번째(0부터) 충돌 후보를 실제 공개와 같은 계산으로 구한다.
pub(crate) fn resolve_output_folder_attempt(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    attempt: u64,
) -> Result<PathBuf, EngineError> {
    let parsed = parse_template(template)?;
    let values = TokenValues::from_metadata(metadata);
    let suffix = suffix_for_attempt(parsed.uses(Token::Id), metadata.article_id, attempt);
    Ok(resolve_with_values(
        download_root,
        &parsed,
        &suffix,
        &values,
    ))
}

/// 대소문자를 무시한 경로 비교용 키.
///
/// 비교하기 전에 [`std::path::absolute`]로 Windows가 파일을 열 때 쓰는 표기로
/// 정리한다(`.`, `..`, 구간 끝의 점과 공백). 디스크에 접근하지 않으며, 절대
/// 경로로 만들지 못하면 원래 경로를 쓴다. 저장된 경로나 화면에 보이는 경로는
/// 바꾸지 않는다.
pub(crate) fn path_key(path: &Path) -> String {
    let normalized = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = normalized.to_string_lossy();
    #[cfg(windows)]
    let text = text.replace('/', "\\");
    text.to_uppercase()
}

/// 기록된 최종 경로가 이 작업의 템플릿과 작품 정보로 나올 수 있는 이름인지 본다.
///
/// 마지막 구간에 붙을 수 있는 충돌 접미사를 같은 [`suffix_for_attempt`] 규칙으로
/// 확인한다.
pub(crate) fn recorded_final_folder_is_owned(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    recorded: &Path,
) -> Result<bool, EngineError> {
    let parsed = parse_template(template)?;
    let values = TokenValues::from_metadata(metadata);
    let uses_id = parsed.uses(Token::Id);
    let article_id = metadata.article_id;
    let mut attempts = vec![0u64, 1];
    if let Some(number) = recorded
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(trailing_numbered_suffix)
    {
        attempts.push(number);
        if let Some(previous) = number.checked_sub(1) {
            attempts.push(previous);
        }
    }
    attempts.sort_unstable();
    attempts.dedup();
    for attempt in attempts {
        let suffix = suffix_for_attempt(uses_id, article_id, attempt);
        if resolve_with_values(download_root, &parsed, &suffix, &values) == recorded {
            return Ok(true);
        }
        // 이전 버전에서 기록한 경로는 백업 이름 예산이 생기기 전의 최종 경로
        // 예산으로 줄인 이름일 수 있다. 그런 이름도 이 작업의 기록으로 인정해
        // 이전 작업과 진행률을 잃지 않게 한다. 새 이름과 교체 백업은 위의
        // 새 예산을 따른다.
        if resolve_with_values_and_budget(download_root, &parsed, &suffix, &values, false)
            == recorded
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn trailing_numbered_suffix(name: &str) -> Option<u64> {
    let inner = name.strip_suffix(')')?;
    let open = inner.rfind(" (")?;
    let digits = &inner[open + 2..];
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = digits.parse().ok()?;
    (number >= 2).then_some(number)
}

/// 미리보기 명령이 저장 검증·실제 공개와 같은 계산을 쓰도록 제공하는 예시 작품.
///
/// 작가를 3명 두어 ` 외 1명`이 드러나게 하고, 한국어 제목과 숫자 id를 쓴다.
pub(crate) fn preview_example_article() -> ArticleMetadata {
    let tag = |id, name: &str| TagRef {
        id,
        name: name.to_string(),
    };
    ArticleMetadata {
        article_id: PREVIEW_EXAMPLE_ID,
        title: "별빛 아래의 약속".to_string(),
        artists: vec![tag(1, "아오이"), tag(2, "사쿠라"), tag(3, "미나토")],
        groups: vec![tag(4, "별빛 동인지")],
        parodies: vec![tag(5, "원작 패러디")],
        characters: vec![tag(6, "주인공"), tag(7, "친구"), tag(8, "선배")],
        tags: vec![tag(9, "로맨스")],
        language: Language::Mapped {
            name: "한국어".to_string(),
            code: "ko".to_string(),
        },
        category: Some(tag(10, "Hentai CG")),
        cover_url: Url::parse("https://hentaipaw.com/covers/984195.webp")
            .expect("the static preview cover URL is valid"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(article_id: u64, title: &str) -> ArticleMetadata {
        ArticleMetadata {
            article_id,
            title: title.to_string(),
            artists: vec![TagRef {
                id: 1,
                name: "작가".to_string(),
            }],
            groups: Vec::new(),
            parodies: Vec::new(),
            characters: Vec::new(),
            tags: Vec::new(),
            language: Language::Missing,
            category: None,
            cover_url: Url::parse("https://example.invalid/cover.webp").expect("valid URL"),
        }
    }

    fn names(article_id: u64, title: &str, artists: &[&str], groups: &[&str]) -> ArticleMetadata {
        let mut metadata = metadata(article_id, title);
        metadata.artists = artists
            .iter()
            .enumerate()
            .map(|(index, name)| TagRef {
                id: index as u32 + 1,
                name: (*name).to_string(),
            })
            .collect();
        metadata.groups = groups
            .iter()
            .enumerate()
            .map(|(index, name)| TagRef {
                id: index as u32 + 100,
                name: (*name).to_string(),
            })
            .collect();
        metadata
    }

    /// 실제 경로 길이를 UTF-16 단위로 잰다. 테스트도 같은 기준으로 확인한다.
    fn units(path: &Path) -> usize {
        path.to_string_lossy().encode_utf16().count()
    }

    #[cfg(windows)]
    fn absolute_root(units: usize) -> PathBuf {
        assert!(units >= 3);
        PathBuf::from(format!("C:\\{}", "r".repeat(units - 3)))
    }

    #[cfg(not(windows))]
    fn absolute_root(units: usize) -> PathBuf {
        assert!(units >= 1);
        PathBuf::from(format!("/{}", "r".repeat(units - 1)))
    }

    fn default_metadata(article_id: u64) -> ArticleMetadata {
        let mut metadata = metadata(article_id, "제목");
        metadata.artists = vec![TagRef {
            id: 1,
            name: "작가".to_string(),
        }];
        metadata
    }

    #[test]
    fn template_grammar_rejects_unknown_tokens_and_invalid_paths() {
        for template in ["{unknown}", "{}", "{id", "id}", "{id}}", "{{id}}", "{ id }"] {
            let error = validate_output_template(template).expect_err(template);
            assert_eq!(
                error.code,
                ErrorCode::OutputTemplateUnknownToken,
                "{template}: {error:?}"
            );
        }
        for template in [
            "", "/", "a//b", "a/", "/a", ".", "..", "a/./b", "a/../b", "C:/x", "C:x", "a:b", "a<b",
            "a>b", "a\"b", "a|b", "a?b", "a*b", "a\\b", "a\u{0}b", "a\nb", "a\tb",
        ] {
            let error = validate_output_template(template).expect_err(template);
            assert_eq!(
                error.code,
                ErrorCode::OutputTemplateInvalidPath,
                "{template:?}: {error:?}"
            );
        }
        for template in [
            DEFAULT_OUTPUT_TEMPLATE,
            "{language}/[{artist}] {title} ({id})",
            "{id}/{title}",
            "...",
            ".hidden/{title}",
            "  {title}  ",
        ] {
            validate_output_template(template).expect(template);
        }
    }

    #[test]
    fn token_values_join_names_and_fall_back_like_the_contract() {
        let mut article = names(42, "제목", &["A", "B", "C", "D"], &["G1", "G2", "G3"]);
        article.parodies = vec![
            TagRef {
                id: 1,
                name: "P1".into(),
            },
            TagRef {
                id: 2,
                name: "P2".into(),
            },
            TagRef {
                id: 3,
                name: "P3".into(),
            },
            TagRef {
                id: 4,
                name: "P4".into(),
            },
        ];
        article.characters = vec![
            TagRef {
                id: 1,
                name: "C1".into(),
            },
            TagRef {
                id: 2,
                name: "C2".into(),
            },
            TagRef {
                id: 3,
                name: "C3".into(),
            },
        ];
        article.language = Language::Mapped {
            name: "한국어".into(),
            code: "ko".into(),
        };
        article.category = Some(TagRef {
            id: 1,
            name: "Hentai CG".into(),
        });
        let template = "{artist} ~ {group} ~ {parody} ~ {character} ~ {language} ~ {category} ~ {id} ~ {title}";
        let root = absolute_root(20);
        let path = resolve_output_folder(&root, template, &article).expect("values fit");
        let leaf = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            leaf,
            "A, B 외 2명 ~ G1, G2 외 1명 ~ P1, P2 외 2개 ~ C1, C2 외 1명 ~ 한국어 ~ Hentai CG ~ 42 ~ 제목"
        );

        for (article, expected) in [
            (names(1, "제목", &[], &["G1", "G2"]), "G1, G2"),
            (names(1, "제목", &[], &[]), "Unknown"),
        ] {
            let path = resolve_output_folder(&absolute_root(20), "{artist}", &article)
                .expect("fallback resolves");
            assert_eq!(path.file_name().unwrap().to_string_lossy(), expected);
        }

        article.language = Language::Missing;
        article.category = None;
        article.artists.clear();
        article.groups.clear();
        let path = resolve_output_folder(
            &absolute_root(20),
            "{artist} ~ {group} ~ {character} ~ {language} ~ {category} ~ {parody}",
            &article,
        )
        .expect("missing values resolve");
        let leaf = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            leaf.starts_with("Unknown ~ Unknown ~ C1, C2 외 1명 ~ Unknown ~ Unknown ~ "),
            "{leaf}"
        );
    }

    #[test]
    fn values_are_sanitized_and_segments_are_trimmed_and_reserved() {
        let mut article = metadata(7, "  A<>:\"/\\|?*\u{1}제목...  ");
        article.artists = vec![TagRef {
            id: 1,
            name: "CON".to_string(),
        }];
        let root = absolute_root(20);
        let path = resolve_output_folder(&root, "{title}", &article).expect("sanitized");
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "A_________제목"
        );

        let path = resolve_output_folder(&root, "{artist}", &article).expect("reserved");
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "_CON");

        // 값 안의 /는 하위 폴더가 아니라 문자로 바뀐다.
        let slash_title = metadata(7, "A/B");
        let path = resolve_output_folder(&root, "{title}", &slash_title).expect("value");
        assert_eq!(path.parent(), Some(root.as_path()));
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "A_B");

        for (template, expected) in [
            ("  ...  ", "_"),
            ("a./b..", "a/b"),
            ("con.txt", "_con.txt"),
            ("COM1.webp", "_COM1.webp"),
            ("COM¹", "_COM¹"),
            ("COM²", "_COM²"),
            ("COM³.txt", "_COM³.txt"),
            ("LPT9", "_LPT9"),
            ("LPT¹", "_LPT¹"),
            ("LPT².webp", "_LPT².webp"),
            ("LPT³", "_LPT³"),
            ("nul.tar.gz", "_nul.tar.gz"),
            (".hentaipaw-staging", "_.hentaipaw-staging"),
            (".hentaipaw-staging.", "_.hentaipaw-staging"),
            ("com10", "com10"),
            ("console", "console"),
            ("auxiliary", "auxiliary"),
        ] {
            let root = absolute_root(20);
            let inline = metadata(1, "x");
            let path = resolve_output_folder(&root, template, &inline)
                .unwrap_or_else(|error| panic!("{template}: {error:?}"));
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            assert_eq!(relative, expected, "{template}");
        }
    }

    #[test]
    fn long_korean_titles_are_truncated_on_grapheme_boundaries_and_keep_id() {
        let root = absolute_root(80);
        let title = format!("{}가", "e\u{301}".repeat(200));
        let article = metadata(123456, &title);
        let path = resolve_output_folder(&root, "[{artist}] {title} ({id})", &article)
            .expect("long title truncates");
        let leaf = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(leaf.ends_with(" (123456)"), "{leaf}");
        assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
        assert!(units(&archive_part_path(&path)) <= MAX_ABSOLUTE_PATH_UTF16);
        assert!(
            units(&backup_folder_path(&path).join(LONGEST_FINAL_FILE_NAME))
                <= MAX_ABSOLUTE_PATH_UTF16
        );
        assert!(units(&backup_archive_path(&path)) <= MAX_ABSOLUTE_PATH_UTF16);
        assert!(units(&staging_budget_path(&root)) <= MAX_ABSOLUTE_PATH_UTF16);
        for segment in path.strip_prefix(&root).unwrap().components() {
            assert!(units(Path::new(segment.as_os_str())) <= MAX_SEGMENT_UTF16);
        }
        // 줄인 제목은 원래 제목 grapheme의 앞부분만 이어 붙인 것이어야 한다.
        let title_part = leaf
            .strip_prefix("[작가] ")
            .and_then(|rest| rest.strip_suffix(" (123456)"))
            .expect("truncated title keeps literals and id");
        let graphemes = title.graphemes(true).collect::<Vec<_>>();
        let kept = title_part.graphemes(true).collect::<Vec<_>>();
        assert!(!kept.is_empty());
        assert_eq!(kept.as_slice(), &graphemes[..kept.len()]);
        assert!(kept.len() < graphemes.len());
        assert!(
            title_part.ends_with("e\u{301}"),
            "combining grapheme must not be split: {title_part:?}"
        );
    }

    #[test]
    fn title_truncates_first_then_longest_other_values_while_id_and_literals_stay() {
        // 루트 137은 staging `.part` 예산까지 꽉 채우는 길이다. 여기서는
        // 최종 경로와 교체 백업 이름 예산으로만 제목과 다른 값을 줄이는 순서를
        // 확인한다.
        let root = absolute_root(137);
        let mut article = metadata(42, &"제목".repeat(100));
        article.artists = vec![TagRef {
            id: 1,
            name: "가".repeat(50),
        }];
        article.language = Language::Unrecognized {
            name: "a".repeat(20),
        };
        let template = "LITERAL/{artist}/{title}/{language}";
        let path =
            resolve_output_folder(&root, template, &article).expect("other values are truncated");
        let relative = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let segments = relative.split('/').collect::<Vec<_>>();
        assert_eq!(
            segments[2], "_",
            "title should be reduced first: {relative}"
        );
        let artist = segments[1];
        assert_eq!(artist.encode_utf16().count(), 32, "{artist:?}");
        let language = segments[3];
        assert_eq!(language.encode_utf16().count(), 20, "{relative}");

        // `{id}`와 직접 쓴 글자는 줄지 않는다.
        let mut big_id = article.clone();
        big_id.article_id = i64::MAX as u64;
        let path_with_id = resolve_output_folder(&root, "LITERAL/{id}/{title}", &big_id)
            .expect("id and literals stay");
        let leaf_with_id = path_with_id
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let prefix = format!("LITERAL/{}/", i64::MAX);
        assert!(leaf_with_id.starts_with(&prefix), "{leaf_with_id}");
        let title = leaf_with_id.strip_prefix(&prefix).unwrap();
        assert_eq!(title.encode_utf16().count(), 35, "{leaf_with_id}");
    }

    #[test]
    fn settings_budget_rejects_only_combinations_that_cannot_fit_even_when_empty() {
        let root = absolute_root(60);
        validate_output_path_budget(&root, DEFAULT_OUTPUT_TEMPLATE).expect("default fits");
        validate_output_path_budget(&root, "{id}").expect("id fits");

        // 직접 쓴 글자만으로 이미 예산을 넘는 경우.
        let literal = "x".repeat(230);
        let error = validate_output_path_budget(&root, &literal).expect_err("literal too long");
        assert_eq!(error.code, ErrorCode::OutputPathTooLong);

        // 최종 결과물 경로 자체는 예산 안이어도 그 옆의 교체 백업 이름과
        // 백업 폴더 안의 가장 긴 파일 이름까지 예산에 들어가야 한다.
        let backup_long_literal = "x".repeat(185);
        let error = validate_output_path_budget(&absolute_root(20), &backup_long_literal)
            .expect_err("backup name pushes the path over the budget");
        assert_eq!(error.code, ErrorCode::OutputPathTooLong);

        // 루트 자체가 staging `.part` 경로 예산을 넘는 경우.
        let too_long_root = absolute_root(160);
        let error = validate_output_path_budget(&too_long_root, "{id}")
            .expect_err("staging path is too long");
        assert_eq!(error.code, ErrorCode::OutputPathTooLong);

        // `{id}` 없는 템플릿은 ` ({id}) (9999)` 접미사 자리까지 예약한다.
        let with_id_free_space = format!("{} {{title}}", "x".repeat(140));
        let error = validate_output_path_budget(&root, &with_id_free_space)
            .expect_err("no-id suffix reserve pushes over the budget");
        assert_eq!(error.code, ErrorCode::OutputPathTooLong);

        // 값이 아주 길어도 저장해 둔 규칙이면 실제 계산은 줄여서 성공한다.
        let mut article = default_metadata(123456);
        article.title = "가".repeat(3000);
        let path = resolve_output_folder(&root, DEFAULT_OUTPUT_TEMPLATE, &article)
            .expect("accepted rule must always resolve");
        assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
    }

    #[test]
    fn runtime_naming_trims_but_never_rejects_for_length() {
        // 실행 중 계산은 예산을 넘더라도 거부하지 않는다. 줄일 값이 없으면 그대로
        // 돌려주고, 저장 검증만 `output_path_too_long`을 낸다.
        let root = absolute_root(60);
        let article = default_metadata(984195);
        let very_long_root = absolute_root(220);
        let path = resolve_output_folder(&very_long_root, DEFAULT_OUTPUT_TEMPLATE, &article)
            .expect("runtime naming does not reject a long root");
        assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) > MAX_ABSOLUTE_PATH_UTF16);
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(" (984195)"));
        let literal = "x".repeat(230);
        let path = resolve_output_folder(&root, &literal, &article)
            .expect("runtime naming does not reject a long literal");
        assert_eq!(path.file_name().unwrap().to_string_lossy(), literal);
    }

    #[test]
    fn suffixes_follow_attempt_number_and_apply_only_to_last_segment() {
        let root = absolute_root(50);
        let article = default_metadata(99);
        let template = "{artist}/{title}";
        let no_id_names = (0..=3)
            .map(|attempt| {
                resolve_output_folder_attempt(&root, template, &article, attempt)
                    .expect("valid template")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            no_id_names,
            vec![
                root.join("작가").join("제목"),
                root.join("작가").join("제목 (99)"),
                root.join("작가").join("제목 (99) (2)"),
                root.join("작가").join("제목 (99) (3)"),
            ]
        );
        for path in &no_id_names {
            assert_eq!(path.parent(), Some(root.join("작가").as_path()));
        }

        let template_with_id = "{artist}/{title} ({id})";
        let with_id_names = (0..=2)
            .map(|attempt| {
                resolve_output_folder_attempt(&root, template_with_id, &article, attempt)
                    .expect("valid template")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            with_id_names,
            vec![
                root.join("작가").join("제목 (99)"),
                root.join("작가").join("제목 (99) (2)"),
                root.join("작가").join("제목 (99) (3)"),
            ]
        );
        for path in &with_id_names {
            assert_eq!(path.parent(), Some(root.join("작가").as_path()));
        }
    }

    #[test]
    fn suffix_fitting_rechecks_length_and_parentheses_are_preserved() {
        let root = absolute_root(137);
        let mut article = default_metadata(123456);
        article.title = "한글제목".repeat(80);
        let template = "{title}";
        let base = resolve_output_folder(&root, template, &article).expect("base fits");
        let id_suffix =
            resolve_output_folder_attempt(&root, template, &article, 1).expect("id suffix fits");
        let two = resolve_output_folder_attempt(&root, template, &article, 2)
            .expect("numbered suffix fits");
        for path in [&base, &id_suffix, &two] {
            assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
            assert!(units(&archive_part_path(path)) <= MAX_ABSOLUTE_PATH_UTF16);
        }
        assert!(id_suffix
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(" (123456)"));
        assert!(two
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(" (123456) (2)"));
        assert!(base != id_suffix && id_suffix != two);
        for recorded in [&base, &id_suffix, &two] {
            assert!(
                recorded_final_folder_is_owned(&root, template, &article, recorded).unwrap(),
                "{} must be owned after re-truncating for the suffix",
                recorded.display()
            );
        }
    }

    #[test]
    fn recorded_paths_are_owned_only_for_the_same_template_metadata_and_root() {
        let root = absolute_root(50);
        let article = default_metadata(77);
        let template = "{artist}/{title}";
        let base = resolve_output_folder(&root, template, &article).expect("base resolves");
        let id_suffix = resolve_output_folder_attempt(&root, template, &article, 1)
            .expect("id suffix resolves");
        let two = resolve_output_folder_attempt(&root, template, &article, 2)
            .expect("numbered suffix resolves");
        for owned in [&base, &id_suffix, &two] {
            assert!(recorded_final_folder_is_owned(&root, template, &article, owned).unwrap());
        }
        let mut other_metadata = default_metadata(78);
        other_metadata.title = "다른 제목".to_string();
        let other_path = resolve_output_folder(&root, template, &other_metadata).unwrap();
        assert!(!recorded_final_folder_is_owned(&root, template, &article, &other_path).unwrap());
        assert!(!recorded_final_folder_is_owned(&root, "{id}", &article, &base).unwrap());
        for rejected in [
            root.join("작가").join("제목 (1)"),
            root.join("작가").join("제목 (2)"),
            root.join("작가").join("제목 (0)"),
            root.join("작가").join("제목 (02)"),
            root.join("작가").join("제목 (2) extra"),
            root.join("작가").join("제목 (77) (0)"),
            root.join("작가").join("제목 (77) (1)"),
            root.join("작가").join("제목 (77) (02)"),
            root.join("작가").join("제목 (77) (2) extra"),
            root.join("작가").join("제목 "),
            root.join("다른 작가").join("제목"),
        ] {
            assert!(
                !recorded_final_folder_is_owned(&root, template, &article, &rejected).unwrap(),
                "{} must not be owned",
                rejected.display()
            );
        }
        assert!(!recorded_final_folder_is_owned(
            &root,
            template,
            &article,
            &root.with_file_name("outside").join("작가").join("제목")
        )
        .unwrap());

        let with_id = "{title} ({id})";
        let base_with_id = resolve_output_folder(&root, with_id, &article).unwrap();
        let numbered = resolve_output_folder_attempt(&root, with_id, &article, 1).unwrap();
        assert!(recorded_final_folder_is_owned(&root, with_id, &article, &base_with_id).unwrap());
        assert!(recorded_final_folder_is_owned(&root, with_id, &article, &numbered).unwrap());
        assert!(!recorded_final_folder_is_owned(
            &root,
            with_id,
            &article,
            &root.join(format!("{} (77) (1)", article.title))
        )
        .unwrap());
        assert!(!recorded_final_folder_is_owned(
            &root,
            with_id,
            &article,
            &root.join(format!("{} (2)", article.title))
        )
        .unwrap());

        let id_article = default_metadata(123);
        let id_base = resolve_output_folder(&root, "{id}", &id_article).unwrap();
        let id_ten = resolve_output_folder_attempt(&root, "{id}", &id_article, 9).unwrap();
        assert!(recorded_final_folder_is_owned(&root, "{id}", &id_article, &id_base).unwrap());
        assert!(recorded_final_folder_is_owned(&root, "{id}", &id_article, &id_ten).unwrap());
        for rejected in [
            "123 (1)",
            "123 (0)",
            "123 (02)",
            "123 (2) extra",
            "124",
            "x123",
        ] {
            assert!(
                !recorded_final_folder_is_owned(&root, "{id}", &id_article, &root.join(rejected))
                    .unwrap(),
                "{rejected} must not be owned"
            );
        }
    }

    #[test]
    fn legacy_recorded_paths_from_before_the_backup_budget_are_still_owned() {
        let root = absolute_root(50);
        let mut article = default_metadata(77);
        article.title = "가".repeat(300);
        let template = "{title}";
        let parsed = parse_template(template).expect("valid legacy template");
        let values = TokenValues::from_metadata(&article);
        let legacy = resolve_with_values_and_budget(&root, &parsed, "", &values, false);
        let current = resolve_output_folder(&root, template, &article).expect("current path");
        assert_ne!(legacy, current, "the backup budget changes new names");
        assert!(!replacement_backup_paths_fit(&legacy));
        assert!(replacement_backup_paths_fit(&current));
        assert!(
            recorded_final_folder_is_owned(&root, template, &article, &legacy).unwrap(),
            "schema 6 recorded names must remain owned after the budget change"
        );
        assert!(recorded_final_folder_is_owned(&root, template, &article, &current).unwrap());
    }

    #[test]
    fn path_key_folds_case_and_slashes() {
        let key = path_key(Path::new(r"C:\Downloads\Foo (2)"));
        assert_eq!(key, path_key(Path::new("c:/downloads/foo (2)")));
        assert_eq!(key, path_key(Path::new(r"C:\Downloads\.\Foo (2)")));
        // POSIX의 `std::path::absolute`는 `..`을 남기므로 Windows 표기 정리만 본다.
        #[cfg(windows)]
        assert_eq!(key, path_key(Path::new(r"C:\Downloads\shared\..\Foo (2)")));
        assert_eq!(path_key(Path::new("XΣ")), path_key(Path::new("xσ")));
        assert_ne!(key, path_key(Path::new(r"D:\Downloads\Foo (2)")));
    }
}
