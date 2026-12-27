//! Windows-safe output naming templates.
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
pub const DEFAULT_OUTPUT_TEMPLATE: &str = "[{artist}] {title} ({id})";

/// **Slide** staging 폴더를 담는 download root 아래 이름.
pub(crate) const STAGING_PARENT_NAME: &str = ".hentaipaw-staging";

const MAX_SEGMENT_UTF16: usize = 255;
const MAX_ABSOLUTE_PATH_UTF16: usize = 240;

/// 10자리 슬라이드 번호 + `.` + 최대 10자 확장자. 최종 폴더 안에서 가장 긴
/// 파일 이름의 UTF-16 길이(21)를 나타내는 대표 이름이다.
const LONGEST_FINAL_FILE_NAME: &str = "0000000000.xxxxxxxxxx";
const ARCHIVE_PART_SUFFIX: &str = ".cbz.part";
const PART_SUFFIX: &str = ".part";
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
    fn from_article(article_id: u64, metadata: Option<&ArticleMetadata>) -> Self {
        let mut values: [String; 8] = std::array::from_fn(|_| String::new());
        values[Token::Id.index()] = article_id.to_string();
        if let Some(metadata) = metadata {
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
        } else {
            for token in [
                Token::Artist,
                Token::Group,
                Token::Parody,
                Token::Character,
                Token::Language,
                Token::Category,
            ] {
                values[token.index()] = "Unknown".to_string();
            }
        }
        Self { values }
    }

    /// 모든 줄일 수 있는 값을 0으로 두고 `{id}`만 실제 값으로 남긴다.
    fn minimal_for_id(article_id: u64) -> Self {
        let mut values = Self::from_article(article_id, None);
        for token in Token::TRUNCATABLE {
            values.values[token.index()].clear();
        }
        values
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
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9'))
    })
}

fn build_segments(
    parsed: &ParsedTemplate,
    values: &TokenValues,
    suffix: Option<&str>,
) -> Vec<String> {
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
                if let Some(suffix) = suffix {
                    segment.push_str(suffix);
                }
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
    path_units(&archive_part_path(&folder)) <= MAX_ABSOLUTE_PATH_UTF16
}

fn drop_last_grapheme(value: &mut String) {
    if let Some((index, _)) = value.grapheme_indices(true).next_back() {
        value.truncate(index);
    }
}

fn resolve_with_values(
    download_root: &Path,
    parsed: &ParsedTemplate,
    article_id: u64,
    suffix: Option<&str>,
    values: &TokenValues,
) -> Result<PathBuf, EngineError> {
    if !staging_path_fits(download_root) {
        return Err(output_path_too_long_error());
    }
    let minimal = TokenValues::minimal_for_id(article_id);
    if !path_fits(download_root, &build_segments(parsed, &minimal, suffix)) {
        return Err(output_path_too_long_error());
    }

    let mut values = values.clone();
    loop {
        let segments = build_segments(parsed, &values, suffix);
        if path_fits(download_root, &segments) {
            return Ok(join_segments(download_root, &segments));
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
            return Err(output_path_too_long_error());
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
        " (9999)".to_string()
    } else {
        format!(" ({largest_id})")
    };
    if !staging_path_fits(download_root)
        || !path_fits(
            download_root,
            &build_segments(&parsed, &minimal, Some(&suffix)),
        )
    {
        return Err(output_path_too_long_error());
    }
    Ok(())
}

/// 충돌 접미사 없이 실제 공개와 같은 계산으로 최종 폴더 경로를 구한다.
pub(crate) fn resolve_output_folder(
    download_root: &Path,
    template: &str,
    article_id: u64,
    metadata: Option<&ArticleMetadata>,
) -> Result<PathBuf, EngineError> {
    let parsed = parse_template(template)?;
    let values = TokenValues::from_article(article_id, metadata);
    resolve_with_values(download_root, &parsed, article_id, None, &values)
}

/// 충돌한 이름을 피하기 위해 고를 수 있는 경로를 순서대로 만든다.
///
/// 템플릿에 `{id}`가 있으면 `기본 → (2) → (3) …`, 없으면
/// `기본 → ({id}) → (2) → (3) …` 순서다. 접미사는 마지막 구간에만 붙고
/// 길이 예산에도 포함한다.
pub(crate) struct FinalFolderCandidates {
    download_root: PathBuf,
    parsed: ParsedTemplate,
    article_id: u64,
    values: TokenValues,
    state: CandidateState,
}

#[derive(Debug, Clone, Copy)]
enum CandidateState {
    Base,
    IdSuffix,
    Numbered(u64),
    Exhausted,
}

impl FinalFolderCandidates {
    pub(crate) fn next_candidate(&mut self) -> Result<Option<PathBuf>, EngineError> {
        let (suffix, next_state) = match self.state {
            CandidateState::Exhausted => return Ok(None),
            CandidateState::Base => {
                let next = if self.parsed.uses(Token::Id) {
                    CandidateState::Numbered(2)
                } else {
                    CandidateState::IdSuffix
                };
                (None, next)
            }
            CandidateState::IdSuffix => (
                Some(format!(" ({})", self.article_id)),
                CandidateState::Numbered(2),
            ),
            CandidateState::Numbered(number) => {
                let next = match number.checked_add(1) {
                    Some(next) => CandidateState::Numbered(next),
                    None => CandidateState::Exhausted,
                };
                (Some(format!(" ({number})")), next)
            }
        };
        let candidate = resolve_with_values(
            &self.download_root,
            &self.parsed,
            self.article_id,
            suffix.as_deref(),
            &self.values,
        )?;
        self.state = next_state;
        Ok(Some(candidate))
    }
}

pub(crate) fn final_folder_candidates(
    download_root: &Path,
    template: &str,
    article_id: u64,
    metadata: Option<&ArticleMetadata>,
) -> Result<FinalFolderCandidates, EngineError> {
    let parsed = parse_template(template)?;
    let values = TokenValues::from_article(article_id, metadata);
    Ok(FinalFolderCandidates {
        download_root: download_root.to_path_buf(),
        parsed,
        article_id,
        values,
        state: CandidateState::Base,
    })
}

/// 대소문자를 무시한 경로 비교용 키.
pub(crate) fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let text = text.replace('/', "\\");
    text.to_lowercase()
}

/// 기록된 최종 경로가 이 작업의 템플릿과 작품 정보로 나올 수 있는 이름인지 본다.
///
/// 기본 이름, 템플릿에 `{id}`가 없을 때의 ` ({id})`, 마지막 구간의
/// ` (2)`·` (3)`… 접미사까지 실제 계산 결과와 정확히 같은지 확인한다.
pub(crate) fn recorded_final_folder_is_owned(
    download_root: &Path,
    template: &str,
    article_id: u64,
    metadata: Option<&ArticleMetadata>,
    recorded: &Path,
) -> Result<bool, EngineError> {
    let parsed = parse_template(template)?;
    let values = TokenValues::from_article(article_id, metadata);
    let matches = |suffix: Option<&str>| -> Result<bool, EngineError> {
        match resolve_with_values(download_root, &parsed, article_id, suffix, &values) {
            Ok(candidate) => Ok(candidate == recorded),
            Err(error) if error.code == ErrorCode::OutputPathTooLong => Ok(false),
            Err(error) => Err(error),
        }
    };
    if matches(None)? {
        return Ok(true);
    }
    if !parsed.uses(Token::Id) && matches(Some(&format!(" ({article_id})")))? {
        return Ok(true);
    }
    if let Some(name) = recorded.file_name().and_then(|name| name.to_str()) {
        if let Some(number) = trailing_numbered_suffix(name) {
            if matches(Some(&format!(" ({number})")))? {
                return Ok(true);
            }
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
pub fn preview_example_article() -> ArticleMetadata {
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
        let path = resolve_output_folder(&root, template, article.article_id, Some(&article))
            .expect("values fit");
        let leaf = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            leaf,
            "A, B 외 2명 ~ G1, G2 외 1명 ~ P1, P2 외 2개 ~ C1, C2 외 1명 ~ 한국어 ~ Hentai CG ~ 42 ~ 제목"
        );

        for (article, expected) in [
            (names(1, "제목", &[], &["G1", "G2"]), "G1, G2"),
            (names(1, "제목", &[], &[]), "Unknown"),
        ] {
            let path = resolve_output_folder(&absolute_root(20), "{artist}", 1, Some(&article))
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
            1,
            Some(&article),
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
        let path = resolve_output_folder(&root, "{title}", 7, Some(&article)).expect("sanitized");
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "A_________제목"
        );

        let path = resolve_output_folder(&root, "{artist}", 7, Some(&article)).expect("reserved");
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "_CON");

        // 값 안의 /는 하위 폴더가 아니라 문자로 바뀐다.
        let path =
            resolve_output_folder(&root, "{title}", 7, Some(&metadata(7, "A/B"))).expect("value");
        assert_eq!(path.parent(), Some(root.as_path()));
        assert_eq!(path.file_name().unwrap().to_string_lossy(), "A_B");

        for (template, expected) in [
            ("  ...  ", "_"),
            ("a./b..", "a/b"),
            ("con.txt", "_con.txt"),
            ("COM1.webp", "_COM1.webp"),
            ("LPT9", "_LPT9"),
            ("nul.tar.gz", "_nul.tar.gz"),
            (".hentaipaw-staging", "_.hentaipaw-staging"),
            (".hentaipaw-staging.", "_.hentaipaw-staging"),
            ("com10", "com10"),
            ("console", "console"),
            ("auxiliary", "auxiliary"),
        ] {
            let root = absolute_root(20);
            let path = resolve_output_folder(&root, template, 1, Some(&metadata(1, "x")))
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
        let path = resolve_output_folder(
            &root,
            "[{artist}] {title} ({id})",
            article.article_id,
            Some(&article),
        )
        .expect("long title truncates");
        let leaf = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(leaf.ends_with(" (123456)"), "{leaf}");
        assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
        assert!(units(&archive_part_path(&path)) <= MAX_ABSOLUTE_PATH_UTF16);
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
        // 최종 경로 예산으로만 제목과 다른 값을 줄이는 순서를 확인한다.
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
        let path = resolve_output_folder(&root, template, 42, Some(&article))
            .expect("other values are truncated");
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
        assert_eq!(artist.encode_utf16().count(), 49, "{artist:?}");
        let language = segments[3];
        assert_eq!(language.encode_utf16().count(), 20, "{relative}");

        // `{id}`와 직접 쓴 글자는 줄지 않는다.
        let path_with_id = resolve_output_folder(
            &root,
            "LITERAL/{id}/{title}",
            i64::MAX as u64,
            Some(&article),
        )
        .expect("id and literals stay");
        let leaf_with_id = path_with_id
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let prefix = format!("LITERAL/{}/", i64::MAX);
        assert!(leaf_with_id.starts_with(&prefix), "{leaf_with_id}");
        let title = leaf_with_id.strip_prefix(&prefix).unwrap();
        assert_eq!(title.encode_utf16().count(), 52, "{leaf_with_id}");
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

        // 루트 자체가 staging `.part` 경로 예산을 넘는 경우.
        let too_long_root = absolute_root(160);
        let error = validate_output_path_budget(&too_long_root, "{id}")
            .expect_err("staging path is too long");
        assert_eq!(error.code, ErrorCode::OutputPathTooLong);

        // 값이 아주 길어도 저장해 둔 규칙이면 실제 계산은 줄여서 성공한다.
        let mut article = default_metadata(123456);
        article.title = "가".repeat(3000);
        let path = resolve_output_folder(&root, DEFAULT_OUTPUT_TEMPLATE, 123456, Some(&article))
            .expect("accepted rule must always resolve");
        assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
    }

    #[test]
    fn candidates_use_id_collision_suffix_then_numbered_suffixes_only_on_last_segment() {
        let root = absolute_root(50);
        let article = default_metadata(99);
        let template = "{artist}/{title}";
        let mut candidates =
            final_folder_candidates(&root, template, 99, Some(&article)).expect("valid template");
        let base = candidates.next_candidate().unwrap().unwrap();
        let id_suffix = candidates.next_candidate().unwrap().unwrap();
        let two = candidates.next_candidate().unwrap().unwrap();
        let three = candidates.next_candidate().unwrap().unwrap();
        assert_eq!(base, root.join("작가").join("제목"));
        assert_eq!(id_suffix, root.join("작가").join("제목 (99)"));
        assert_eq!(two, root.join("작가").join("제목 (2)"));
        assert_eq!(three, root.join("작가").join("제목 (3)"));

        let template_with_id = "{artist}/{title} ({id})";
        let mut candidates = final_folder_candidates(&root, template_with_id, 99, Some(&article))
            .expect("valid template");
        let base = candidates.next_candidate().unwrap().unwrap();
        let two = candidates.next_candidate().unwrap().unwrap();
        assert_eq!(base, root.join("작가").join("제목 (99)"));
        assert_eq!(two, root.join("작가").join("제목 (99) (2)"));
        assert!(!two.parent().unwrap().to_string_lossy().contains("(2)"));
    }

    #[test]
    fn suffix_fitting_rechecks_length_and_parentheses_are_preserved() {
        let root = absolute_root(137);
        let mut article = default_metadata(123456);
        article.title = "한글제목".repeat(80);
        let template = "{title}";
        let mut candidates =
            final_folder_candidates(&root, template, 123456, Some(&article)).expect("valid");
        let base = candidates.next_candidate().unwrap().unwrap();
        let id_suffix = candidates.next_candidate().unwrap().unwrap();
        let two = candidates.next_candidate().unwrap().unwrap();
        for path in [&base, &id_suffix, &two] {
            assert!(units(&path.join(LONGEST_FINAL_FILE_NAME)) <= MAX_ABSOLUTE_PATH_UTF16);
            assert!(units(&archive_part_path(path)) <= MAX_ABSOLUTE_PATH_UTF16);
        }
        assert!(id_suffix
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(" (123456)"));
        assert!(two.file_name().unwrap().to_string_lossy().ends_with(" (2)"));
        assert!(base != id_suffix && id_suffix != two);
        for recorded in [&base, &id_suffix, &two] {
            assert!(
                recorded_final_folder_is_owned(&root, template, 123456, Some(&article), recorded)
                    .unwrap(),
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
        let mut candidates =
            final_folder_candidates(&root, template, 77, Some(&article)).expect("valid");
        let base = candidates.next_candidate().unwrap().unwrap();
        let id_suffix = candidates.next_candidate().unwrap().unwrap();
        let two = candidates.next_candidate().unwrap().unwrap();
        for owned in [&base, &id_suffix, &two] {
            assert!(
                recorded_final_folder_is_owned(&root, template, 77, Some(&article), owned).unwrap()
            );
        }
        let mut other_metadata = default_metadata(78);
        other_metadata.title = "다른 제목".to_string();
        let other_path = resolve_output_folder(&root, template, 78, Some(&other_metadata)).unwrap();
        assert!(
            !recorded_final_folder_is_owned(&root, template, 77, Some(&article), &other_path)
                .unwrap()
        );
        assert!(!recorded_final_folder_is_owned(&root, "{id}", 77, Some(&article), &base).unwrap());
        assert!(!recorded_final_folder_is_owned(
            &root,
            template,
            77,
            Some(&article),
            &root.join("작가").join("제목 (1)")
        )
        .unwrap());
        for rejected in [
            root.join("작가").join("제목 (0)"),
            root.join("작가").join("제목 (02)"),
            root.join("작가").join("제목 (2) extra"),
            root.join("작가").join("제목 "),
            root.join("다른 작가").join("제목"),
        ] {
            assert!(
                !recorded_final_folder_is_owned(&root, template, 77, Some(&article), &rejected)
                    .unwrap(),
                "{} must not be owned",
                rejected.display()
            );
        }
        assert!(!recorded_final_folder_is_owned(
            &root,
            template,
            77,
            Some(&article),
            &root.with_file_name("outside").join("작가").join("제목")
        )
        .unwrap());

        let with_id = "{title} ({id})";
        let base_with_id = resolve_output_folder(&root, with_id, 77, Some(&article)).unwrap();
        let mut candidates = final_folder_candidates(&root, with_id, 77, Some(&article)).unwrap();
        let _ = candidates.next_candidate().unwrap();
        let numbered = candidates.next_candidate().unwrap().unwrap();
        assert!(
            recorded_final_folder_is_owned(&root, with_id, 77, Some(&article), &base_with_id)
                .unwrap()
        );
        assert!(
            recorded_final_folder_is_owned(&root, with_id, 77, Some(&article), &numbered).unwrap()
        );
        assert!(!recorded_final_folder_is_owned(
            &root,
            with_id,
            77,
            Some(&article),
            &root.join(format!("{} (77) (1)", article.title))
        )
        .unwrap());

        let id_article = default_metadata(123);
        assert!(recorded_final_folder_is_owned(
            &root,
            "{id}",
            123,
            Some(&id_article),
            &root.join("123")
        )
        .unwrap());
        assert!(recorded_final_folder_is_owned(
            &root,
            "{id}",
            123,
            Some(&id_article),
            &root.join("123 (10)")
        )
        .unwrap());
        for rejected in [
            "123 (1)",
            "123 (0)",
            "123 (02)",
            "123 (2) extra",
            "124",
            "x123",
        ] {
            assert!(
                !recorded_final_folder_is_owned(
                    &root,
                    "{id}",
                    123,
                    Some(&id_article),
                    &root.join(rejected)
                )
                .unwrap(),
                "{rejected} must not be owned"
            );
        }
    }

    #[test]
    fn preview_example_shows_three_artists_korean_title_and_numeric_id() {
        let example = preview_example_article();
        assert_eq!(example.artists.len(), 3);
        assert_eq!(example.title, "별빛 아래의 약속");
        assert!(example.article_id > 0);
        let root = PathBuf::from(r"C:\Downloads\HentaiPaw Downloader");
        let path = resolve_output_folder(
            &root,
            DEFAULT_OUTPUT_TEMPLATE,
            example.article_id,
            Some(&example),
        )
        .expect("example resolves");
        assert_eq!(
            path,
            root.join("[아오이, 사쿠라 외 1명] 별빛 아래의 약속 (984195)")
        );
    }

    #[test]
    fn path_key_folds_case_and_slashes() {
        let key = path_key(Path::new(r"C:\Downloads\Foo (2)"));
        assert_eq!(key, path_key(Path::new("c:/downloads/foo (2)")));
        #[cfg(not(windows))]
        assert_ne!(key, path_key(Path::new("/downloads/foo (2)")));
    }
}
