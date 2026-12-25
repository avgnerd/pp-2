use crate::model::Language;
use crate::text::collapse_whitespace;

/// Normalize the label shown in the Article's Language block.
///
/// The site prints native names such as `中文` and `日本語`; both native and
/// English names map to plain BCP 47 codes. Anything else stays explicit.
pub(crate) fn normalize_language(label: Option<&str>) -> Language {
    let Some(raw) = label else {
        return Language::Missing;
    };
    let name = collapse_whitespace(raw);
    if name.is_empty() || name.eq_ignore_ascii_case("N/A") {
        return Language::Missing;
    }
    match bcp47_for(&name) {
        Some(code) => Language::Mapped {
            name,
            code: code.to_string(),
        },
        None => Language::Unrecognized { name },
    }
}

fn bcp47_for(name: &str) -> Option<&'static str> {
    let key = name.trim().to_lowercase();
    let code = match key.as_str() {
        "中文" | "汉语" | "漢語" | "简体中文" | "繁体中文" | "簡體中文" | "繁體中文"
        | "中文 (简体)" | "中文 (繁體)" | "中文（简体）" | "中文（繁體）" | "chinese" => {
            "zh"
        }
        "日本語" | "日語" | "日语" | "japanese" => "ja",
        "english" | "英语" | "英語" | "英文" => "en",
        "한국어" | "한국말" | "korean" => "ko",
        "español" | "espanol" | "spanish" => "es",
        "русский" | "russian" => "ru",
        "português" | "portugues" | "portuguese" => "pt",
        "français" | "francais" | "french" => "fr",
        "ไทย" | "thai" => "th",
        "tiếng việt" | "tieng viet" | "vietnamese" => "vi",
        "italiano" | "italian" => "it",
        "deutsch" | "german" => "de",
        _ => return None,
    };
    Some(code)
}
