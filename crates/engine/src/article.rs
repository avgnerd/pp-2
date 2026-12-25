use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::error::SiteLayoutError;
use crate::language::normalize_language;
use crate::model::{ArticleMetadata, TagRef};
use crate::text::collapse_whitespace;

/// Parse the normalized **Article** metadata from an `/articles/{id}` document.
pub(crate) fn parse_article_metadata(
    html: &str,
    article_id: u64,
    site_base_url: &Url,
) -> Result<ArticleMetadata, SiteLayoutError> {
    let document = Html::parse_document(html);

    let title_selector = selector("#article-details h1");
    let title = document
        .select(&title_selector)
        .next()
        .map(|element| collapse_whitespace(&element.text().collect::<String>()))
        .filter(|title| !title.is_empty())
        .ok_or_else(|| {
            SiteLayoutError("Article title (#article-details h1) was not found".to_string())
        })?;

    let cover_selector = selector("#article-details img[src]");
    let cover_src = document
        .select(&cover_selector)
        .next()
        .and_then(|element| element.value().attr("src"))
        .map(str::trim)
        .filter(|src| !src.is_empty())
        .ok_or_else(|| SiteLayoutError("Article cover image was not found".to_string()))?;
    let cover_url = site_base_url.join(cover_src).map_err(|error| {
        SiteLayoutError(format!(
            "Article cover URL {cover_src:?} is invalid: {error}"
        ))
    })?;
    if !matches!(cover_url.scheme(), "http" | "https") {
        return Err(SiteLayoutError(format!(
            "Article cover URL {cover_src:?} is not an http(s) URL"
        )));
    }

    let container_selector = selector("#article-tag-information");
    let container = document.select(&container_selector).next().ok_or_else(|| {
        SiteLayoutError(
            "Article metadata block (#article-tag-information) was not found".to_string(),
        )
    })?;
    let heading_selector = selector("h3");
    let anchor_selector = selector("a[href]");

    let mut artists = Vec::new();
    let mut groups = Vec::new();
    let mut parodies = Vec::new();
    let mut characters = Vec::new();
    let mut tags = Vec::new();
    let mut language_label: Option<String> = None;
    let mut language_seen = false;
    let mut category: Option<TagRef> = None;
    let mut category_seen = false;
    let mut recognized_sections = 0usize;

    for heading in container.select(&heading_selector) {
        let label = collapse_whitespace(&heading.text().collect::<String>());
        let key = label.trim_end_matches(':').trim().to_ascii_lowercase();
        let Some(block) = heading.parent().and_then(ElementRef::wrap) else {
            continue;
        };
        match key.as_str() {
            "artists" => {
                recognized_sections += 1;
                artists.extend(read_values(block, &anchor_selector)?);
            }
            "groups" => {
                recognized_sections += 1;
                groups.extend(read_values(block, &anchor_selector)?);
            }
            "parodies" => {
                recognized_sections += 1;
                parodies.extend(read_values(block, &anchor_selector)?);
            }
            "characters" => {
                recognized_sections += 1;
                characters.extend(read_values(block, &anchor_selector)?);
            }
            "tags" => {
                recognized_sections += 1;
                tags.extend(read_values(block, &anchor_selector)?);
            }
            "language" => {
                recognized_sections += 1;
                let values = read_values(block, &anchor_selector)?;
                if !language_seen {
                    language_seen = true;
                    language_label = values.first().map(|value| value.name.clone());
                }
            }
            "category" => {
                recognized_sections += 1;
                let values = read_values(block, &anchor_selector)?;
                if !category_seen {
                    category_seen = true;
                    category = values.into_iter().next();
                }
            }
            _ => {}
        }
    }

    if recognized_sections == 0 {
        return Err(SiteLayoutError(
            "Article metadata (#article-tag-information) did not contain any recognized fields"
                .to_string(),
        ));
    }

    Ok(ArticleMetadata {
        article_id,
        title,
        artists,
        groups,
        parodies,
        characters,
        tags,
        language: normalize_language(language_label.as_deref()),
        category,
        cover_url,
    })
}

fn read_values(
    block: ElementRef<'_>,
    anchor_selector: &Selector,
) -> Result<Vec<TagRef>, SiteLayoutError> {
    let mut values = Vec::new();
    for anchor in block.select(anchor_selector) {
        let name = collapse_whitespace(&anchor.text().collect::<String>());
        if name.is_empty() {
            return Err(SiteLayoutError(
                "Article metadata contains a link without a name".to_string(),
            ));
        }
        let href = anchor.value().attr("href").unwrap_or_default();
        let id = numeric_id_from_href(href).ok_or_else(|| {
            SiteLayoutError(format!(
                "Article metadata link {href:?} does not end in a numeric id"
            ))
        })?;
        values.push(TagRef { id, name });
    }
    Ok(values)
}

fn numeric_id_from_href(href: &str) -> Option<u32> {
    let without_query = href.split(['?', '#']).next().unwrap_or(href);
    let trimmed = without_query.trim_end_matches('/');
    let segment = trimmed.rsplit('/').next()?;
    segment.parse::<u32>().ok()
}

fn selector(css: &str) -> Selector {
    Selector::parse(css)
        .unwrap_or_else(|error| panic!("invalid static selector {css:?}: {error:?}"))
}
