//! 原始条目 → 规范化文档：本 crate 的唯一「质量闸门」。

use pinfall_types::{DocId, Lang, NormalizedDocument, PublisherId, RawItem, normalize_title};

use crate::error::{IngestError, Result};
use crate::html::html_to_text;
use crate::url_norm::canonicalize;

/// 文本规范化：HTML → 纯文本 → NFC + 空白折叠。
///
/// 与契约层的 `normalize_title` 分工明确：本函数只负责把来源里的 HTML / 实体
/// 变成纯文本，NFC 与空白折叠仍由契约层实现，避免两套规则漂移。
pub fn normalize_text(raw: &str) -> String {
    normalize_title(&html_to_text(raw))
}

/// 语言判定：先看文本自身字符构成，拉丁文本再退回来源侧提示。
///
/// 汉字优先：标题含汉字即判中文，来源提示不覆盖。拉丁字母只能说明「不是中文」，
/// 无法区分英/法/德/西，因此拉丁文本一律用来源 `lang_hint`（提示为拉丁语种时），
/// 没有提示才按英文——不靠猜语种。
pub fn detect_lang(title: &str, summary: Option<&str>, hint: Option<Lang>) -> Lang {
    let latin_hint = hint.filter(|lang| lang.is_latin_script());
    let detected = Lang::from_dominant_script(title);
    if detected != Lang::Unknown {
        return if detected == Lang::En {
            latin_hint.unwrap_or(Lang::En)
        } else {
            detected
        };
    }
    if let Some(summary) = summary {
        let detected = Lang::from_dominant_script(summary);
        if detected != Lang::Unknown {
            return if detected == Lang::En {
                latin_hint.unwrap_or(Lang::En)
            } else {
                detected
            };
        }
    }
    hint.unwrap_or(Lang::Unknown)
}

/// 规范化单条原始条目。
///
/// 失败情形（URL 非法、标题为空）一律返回错误，由调用方记录；绝不产出占位文档。
pub fn normalize_item(item: RawItem, base: Option<&url::Url>) -> Result<NormalizedDocument> {
    let canonical_url = canonicalize(&item.url, base)?;

    let title = normalize_text(&item.title);
    if title.is_empty() {
        return Err(IngestError::MissingField {
            field: "title",
            context: canonical_url,
        });
    }

    let summary = item
        .summary
        .as_deref()
        .map(normalize_text)
        .filter(|text| !text.is_empty());

    let lang = detect_lang(&title, summary.as_deref(), item.lang_hint);
    let id = DocId::from_url(&canonical_url);
    // 发布者优先取来源显式给出的域名，缺失时回退到规范化 URL 的 host。
    let publisher = item
        .publisher
        .clone()
        .or_else(|| PublisherId::from_url_str(&canonical_url))
        .ok_or_else(|| IngestError::MissingField {
            field: "publisher",
            context: canonical_url.clone(),
        })?;

    Ok(NormalizedDocument {
        id,
        source: item.source,
        publisher: Some(publisher),
        canonical_url,
        title,
        summary,
        published_at: item.published_at,
        time_quality: item.time_quality,
        fetched_at: item.fetched_at,
        lang,
        geo_hints: item.geo_hints,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pinfall_types::SourceId;

    fn raw_item(title: &str, url: &str) -> RawItem {
        RawItem {
            source: SourceId::new("test.feed").expect("合法"),
            publisher: None,
            url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            time_quality: pinfall_types::TimeQuality::BatchOnly,
            lang_hint: None,
            fetched_at: Utc::now(),
            geo_hints: Vec::new(),
        }
    }

    #[test]
    fn normalizes_url_title_and_language() {
        let mut item = raw_item(
            "  美联储  &amp; 欧洲央行\n宣布降息 ",
            "https://X.example/a?utm_source=rss#top",
        );
        item.summary = Some("<p>新华社快讯</p>".to_owned());
        let doc = normalize_item(item, None).expect("合法条目");
        assert_eq!(doc.canonical_url, "https://x.example/a");
        assert_eq!(doc.title, "美联储 & 欧洲央行 宣布降息");
        assert_eq!(doc.summary.as_deref(), Some("新华社快讯"));
        assert_eq!(doc.lang, Lang::Zh);
        assert_eq!(doc.id, DocId::from_url("https://x.example/a"));
    }

    #[test]
    fn rejects_empty_title() {
        let item = raw_item("<p> </p>", "https://example.com/a");
        let err = normalize_item(item, None).expect_err("空标题必须报错");
        assert!(
            matches!(err, IngestError::MissingField { field: "title", .. }),
            "{err}"
        );
    }

    #[test]
    fn keeps_published_missing_instead_of_substituting_fetch_time() {
        let item = raw_item("Tokyo quake", "https://example.com/a");
        let doc = normalize_item(item, None).expect("合法条目");
        assert!(doc.published_at.is_none());
        assert_eq!(doc.lang, Lang::En);
    }

    #[test]
    fn falls_back_to_source_language_hint() {
        let mut item = raw_item("2026 123", "https://example.com/a");
        item.lang_hint = Some(Lang::Zh);
        let doc = normalize_item(item, None).expect("合法条目");
        assert_eq!(doc.lang, Lang::Zh);
    }

    #[test]
    fn latin_titles_take_the_source_language_hint() {
        // 拉丁字母无法区分英/法/德/西：来源提示是唯一依据，不猜。
        for (hint, expected) in [
            (Lang::Fr, Lang::Fr),
            (Lang::De, Lang::De),
            (Lang::Es, Lang::Es),
        ] {
            let mut item = raw_item("Le budget adopté", "https://example.com/a");
            item.lang_hint = Some(hint);
            let doc = normalize_item(item, None).expect("合法条目");
            assert_eq!(doc.lang, expected);
        }
        // 没有拉丁语种提示时保持旧行为（英文）。
        let mut item = raw_item("Tokyo quake", "https://example.com/a");
        item.lang_hint = Some(Lang::Zh);
        let doc = normalize_item(item, None).expect("合法条目");
        assert_eq!(doc.lang, Lang::En);
        // 汉字优先：中文标题不被法语提示覆盖。
        let mut item = raw_item("法国参议院通过预算", "https://example.com/a");
        item.lang_hint = Some(Lang::Fr);
        let doc = normalize_item(item, None).expect("合法条目");
        assert_eq!(doc.lang, Lang::Zh);
    }

    #[test]
    fn publisher_prefers_explicit_value_then_url_host() {
        let mut item = raw_item("Tokyo quake", "https://www.News.Example/a");
        let doc = normalize_item(item.clone(), None).expect("合法条目");
        assert_eq!(
            doc.publisher.as_ref().map(|publisher| publisher.as_str()),
            Some("news.example")
        );

        item.publisher = Some(PublisherId::new("gdelt.example").expect("合法域名"));
        let doc = normalize_item(item, None).expect("合法条目");
        assert_eq!(
            doc.publisher.as_ref().map(|publisher| publisher.as_str()),
            Some("gdelt.example")
        );
    }
}
