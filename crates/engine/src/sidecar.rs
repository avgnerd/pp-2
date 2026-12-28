//! **Metadata Sidecar**(`ComicInfo.xml`, `info.json`) 내용 생성.
//!
//! 두 함수는 **Download Job**에 저장된 메타데이터, 원본 주소, **Slide** 수만
//! 받아 바이트를 만드는 순수 함수다. 파일 쓰기와 staging 소유권 확인은
//! [`crate::staging::OwnedStagingFolder`]가 맡는다.

use serde::Serialize;
use url::Url;

use crate::model::{ArticleMetadata, Language, TagRef};

pub(crate) const COMIC_INFO_XML: &str = "ComicInfo.xml";
pub(crate) const INFO_JSON: &str = "info.json";

const XML_DECLARATION: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;

/// **Article** 메타데이터로 `ComicInfo.xml`의 UTF-8 바이트를 만든다.
///
/// ComicInfo v2.1 초안의 요소 순서를 따르고 값이 없는 요소는 쓰지 않는다.
/// 여러 값은 `, `로 잇고 이름 안의 쉼표는 값이 나뉘지 않게 공백으로 바꾼다.
/// XML 특수 문자는 이스케이프하고 XML 1.0에서 쓸 수 없는 문자는 뺀다.
pub(crate) fn comic_info_xml(
    metadata: &ArticleMetadata,
    source_url: &Url,
    slide_count: u32,
) -> Vec<u8> {
    let mut xml = String::from(XML_DECLARATION);
    xml.push('\n');
    xml.push_str("<ComicInfo>\n");

    push_value(&mut xml, "Title", &xml_text(&metadata.title));
    push_names(
        &mut xml,
        "Writer",
        metadata.artists.iter().map(|tag| tag.name.as_str()),
    );
    push_names(
        &mut xml,
        "Publisher",
        metadata.groups.iter().map(|tag| tag.name.as_str()),
    );
    push_names(
        &mut xml,
        "Genre",
        metadata.category.iter().map(|tag| tag.name.as_str()),
    );
    let mut tags = metadata
        .tags
        .iter()
        .map(|tag| tag.name.clone())
        .collect::<Vec<_>>();
    tags.extend(
        metadata
            .parodies
            .iter()
            .map(|tag| format!("parody:{}", tag.name)),
    );
    push_names(&mut xml, "Tags", tags);
    push_value(&mut xml, "Web", &xml_text(source_url.as_str()));
    push_value(&mut xml, "PageCount", &slide_count.to_string());
    if let Language::Mapped { code, .. } = &metadata.language {
        push_value(&mut xml, "LanguageISO", &xml_text(code));
    }
    push_names(
        &mut xml,
        "Characters",
        metadata.characters.iter().map(|tag| tag.name.as_str()),
    );

    xml.push_str("</ComicInfo>\n");
    xml.into_bytes()
}

/// **Article** 메타데이터로 `info.json`의 UTF-8 바이트를 만든다.
///
/// 들여쓴 JSON 객체이며 값이 없는 필드와 빈 목록은 쓰지 않는다. 이름 안의
/// 쉼표를 포함한 원래 이름은 그대로 남긴다.
pub(crate) fn info_json(metadata: &ArticleMetadata, source_url: &Url, slide_count: u32) -> Vec<u8> {
    let language = match &metadata.language {
        Language::Mapped { name, code } => Some(InfoLanguage {
            name: name.as_str(),
            code: Some(code.as_str()),
        }),
        Language::Unrecognized { name } => Some(InfoLanguage {
            name: name.as_str(),
            code: None,
        }),
        Language::Missing => None,
    };
    let document = InfoDocument {
        article_id: metadata.article_id,
        title: metadata.title.as_str(),
        artists: names(&metadata.artists),
        groups: names(&metadata.groups),
        parodies: names(&metadata.parodies),
        characters: names(&metadata.characters),
        tags: names(&metadata.tags),
        language,
        category: metadata.category.as_ref().map(|tag| tag.name.as_str()),
        source_url: source_url.as_str(),
        slide_count,
    };
    let mut bytes =
        serde_json::to_vec_pretty(&document).expect("info.json serialization cannot fail");
    bytes.push(b'\n');
    bytes
}

/// `.cbz`와 staging 폴더가 함께 쓰는 **Metadata Sidecar** 이름·바이트 목록.
///
/// `ComicInfo.xml` 뒤에 `info.json` 순서다. 한 번 만든 바이트를 두 결과물에
/// 그대로 쓰므로 두 곳의 내용이 갈라지지 않는다.
pub(crate) fn metadata_sidecars(
    metadata: &ArticleMetadata,
    source_url: &Url,
    slide_count: u32,
) -> Vec<(String, Vec<u8>)> {
    vec![
        (
            COMIC_INFO_XML.to_string(),
            comic_info_xml(metadata, source_url, slide_count),
        ),
        (
            INFO_JSON.to_string(),
            info_json(metadata, source_url, slide_count),
        ),
    ]
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InfoDocument<'a> {
    article_id: u64,
    title: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artists: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parodies: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    characters: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<InfoLanguage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'a str>,
    source_url: &'a str,
    slide_count: u32,
}

#[derive(Serialize)]
struct InfoLanguage<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

fn names(tags: &[TagRef]) -> Vec<&str> {
    tags.iter().map(|tag| tag.name.as_str()).collect()
}

fn push_names<I>(xml: &mut String, element: &str, names: I)
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let joined = names
        .into_iter()
        .map(|name| xml_text(&name.as_ref().replace(',', " ")))
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    push_value(xml, element, &joined);
}

fn push_value(xml: &mut String, element: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    xml.push_str("  <");
    xml.push_str(element);
    xml.push('>');
    xml.push_str(value);
    xml.push_str("</");
    xml.push_str(element);
    xml.push_str(">\n");
}

/// XML 1.0 요소 텍스트에 넣을 수 있게 특수 문자를 이스케이프하고 쓸 수 없는
/// 문자를 뺀다.
fn xml_text(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\r' => escaped.push_str("&#xD;"),
            _ if is_xml_1_0_char(character) => escaped.push(character),
            _ => {}
        }
    }
    escaped
}

/// XML 1.0의 `Char` 생성 규칙에 드는 문자인지 본다.
fn is_xml_1_0_char(character: char) -> bool {
    matches!(
        character as u32,
        0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}
