//! 停用词资产：中英基础停用词、媒体套话与法/德/西三语基础停用词，全部来自 `assets/stopwords/`。
//!
//! 禁止把停用词硬编码进源码：资产随二进制内嵌，修改资产即生效，便于人工审查。

use std::collections::BTreeSet;

use pinfall_types::Lang;

use crate::tokenize::is_han;

const ZH_ASSET: &str = include_str!("../../../assets/stopwords/zh.txt");
const EN_ASSET: &str = include_str!("../../../assets/stopwords/en.txt");
const NEWS_ASSET: &str = include_str!("../../../assets/stopwords/news-extra.txt");
const FR_ASSET: &str = include_str!("../../../assets/stopwords/fr.txt");
const DE_ASSET: &str = include_str!("../../../assets/stopwords/de.txt");
const ES_ASSET: &str = include_str!("../../../assets/stopwords/es.txt");

/// 停用词集合：中文按整词 + 单字符（仅用于 n-gram）两级过滤，拉丁语按整词过滤。
///
/// 英/法/德/西各有一张独立词表：不能用英文表兜底其他语种，否则会把 `die`（德语冠词）
/// 与英语 `die` 混为一谈，也会让法语 `pas` 之类的词漏过滤。
#[derive(Debug, Clone, Default)]
pub struct StopWords {
    zh_words: BTreeSet<String>,
    zh_chars: BTreeSet<char>,
    en_words: BTreeSet<String>,
    fr_words: BTreeSet<String>,
    de_words: BTreeSet<String>,
    es_words: BTreeSet<String>,
}

impl StopWords {
    /// 加载随二进制内嵌的六份资产。
    pub fn embedded() -> Self {
        Self::parse(ZH_ASSET, EN_ASSET, NEWS_ASSET, FR_ASSET, DE_ASSET, ES_ASSET)
    }

    /// 从六份资产文本解析。
    ///
    /// - 空行与 `#` 注释行忽略；
    /// - 含汉字的行进入中文表，单字符条目同时作为 n-gram 字符级过滤；
    /// - 拉丁字母行只进入它所属语种的词表，不跨语种共享。
    pub fn parse(zh: &str, en: &str, news: &str, fr: &str, de: &str, es: &str) -> Self {
        let mut stopwords = Self::default();
        for line in zh.lines().chain(news.lines()) {
            let Some(word) = asset_line(line) else {
                continue;
            };
            if !word.chars().any(is_han) {
                continue;
            }
            let mut chars = word.chars();
            if let (Some(first), None) = (chars.next(), chars.next()) {
                stopwords.zh_chars.insert(first);
            }
            stopwords.zh_words.insert(word.to_owned());
        }
        for line in en.lines().chain(news.lines()) {
            let Some(word) = asset_line(line) else {
                continue;
            };
            if !word.chars().any(|ch| ch.is_ascii_alphabetic()) {
                continue;
            }
            stopwords.en_words.insert(word.to_ascii_lowercase());
        }
        for (asset, target) in [
            (fr, &mut stopwords.fr_words),
            (de, &mut stopwords.de_words),
            (es, &mut stopwords.es_words),
        ] {
            for line in asset.lines() {
                let Some(word) = asset_line(line) else {
                    continue;
                };
                if !word.chars().any(|ch| ch.is_alphabetic()) {
                    continue;
                }
                target.insert(word.to_lowercase());
            }
        }
        stopwords
    }

    /// 中文整词是否为停用词。
    pub fn is_zh_word(&self, term: &str) -> bool {
        self.zh_words.contains(term)
    }

    /// n-gram 是否含虚词字符（如「的」「了」），含则视为跨词碎片。
    pub fn has_zh_particle(&self, term: &str) -> bool {
        term.chars().any(|ch| self.zh_chars.contains(&ch))
    }

    /// 英文整词（小写、未词干化）是否为停用词。
    pub fn is_en_word(&self, term: &str) -> bool {
        self.en_words.contains(term)
    }

    /// 拉丁语整词（小写、未词干化）是否属于该语种的停用词。
    ///
    /// `Lang::Zh` 与 `Lang::Unknown` 没有对应的拉丁词表，返回 `false`。
    pub fn is_latin_word(&self, lang: Lang, term: &str) -> bool {
        match lang {
            Lang::En => self.en_words.contains(term),
            Lang::Fr => self.fr_words.contains(term),
            Lang::De => self.de_words.contains(term),
            Lang::Es => self.es_words.contains(term),
            Lang::Zh | Lang::Unknown => false,
        }
    }
}

fn asset_line(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_cover_both_languages() {
        let stopwords = StopWords::embedded();
        assert!(stopwords.is_zh_word("我们"));
        assert!(stopwords.is_zh_word("报道"));
        assert!(stopwords.is_zh_word("记者"));
        assert!(stopwords.is_en_word("the"));
        assert!(stopwords.is_en_word("reported"));
        assert!(stopwords.is_en_word("https"));
        assert!(stopwords.is_en_word("new"));
        assert!(stopwords.is_en_word("news"));
        assert!(stopwords.is_en_word("us"));
        assert!(!stopwords.is_en_word("ai"));
        assert!(!stopwords.is_zh_word("地震"));
        assert!(!stopwords.is_en_word("earthquake"));
    }

    #[test]
    fn calendar_and_number_words_are_filtered_without_topic_loss() {
        let stopwords = StopWords::embedded();
        for noise in [
            "year", "years", "day", "days", "december", "dec", "week", "two", "may",
        ] {
            assert!(stopwords.is_en_word(noise), "{noise} 应作为语料噪声被过滤");
        }
        // 保留有主题指向的词：游行、量级、市场、事件。
        for topical in ["march", "billion", "market", "earthquake", "business"] {
            assert!(
                !stopwords.is_en_word(topical),
                "{topical} 不应被当成噪声过滤"
            );
        }
    }

    #[test]
    fn particles_only_filter_grams() {
        let stopwords = StopWords::embedded();
        assert!(stopwords.has_zh_particle("的地"));
        assert!(!stopwords.has_zh_particle("地震"));
        // 整词过滤不应误杀含「的」的合法词。
        assert!(!stopwords.is_zh_word("目的"));
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let stopwords = StopWords::parse("# 注释\n\n的\n我们\n", "the\n\n", "", "", "", "");
        assert!(stopwords.has_zh_particle("的确"));
        assert!(stopwords.is_zh_word("我们"));
        assert!(stopwords.is_en_word("the"));
    }

    #[test]
    fn european_assets_are_separate_from_english() {
        let stopwords = StopWords::embedded();
        for (lang, word) in [
            (Lang::Fr, "les"),
            (Lang::Fr, "selon"),
            (Lang::De, "der"),
            (Lang::De, "sagt"),
            (Lang::Es, "los"),
            (Lang::Es, "según"),
        ] {
            assert!(stopwords.is_latin_word(lang, word), "{lang:?} 缺少 {word}");
        }
        // 不跨语种共享：法语冠词不该出现在英语表，德语冠词也不该被英语表命中。
        assert!(!stopwords.is_latin_word(Lang::En, "les"));
        assert!(!stopwords.is_latin_word(Lang::En, "der"));
        assert!(!stopwords.is_latin_word(Lang::Fr, "the"));
        assert!(!stopwords.is_latin_word(Lang::Zh, "les"));
        assert!(!stopwords.is_latin_word(Lang::Unknown, "les"));
        // 有主题指向的词不得被噪声表吞掉。
        for (lang, word) in [
            (Lang::Fr, "budget"),
            (Lang::De, "haushalt"),
            (Lang::Es, "presupuesto"),
        ] {
            assert!(!stopwords.is_latin_word(lang, word), "{word} 不应被过滤");
        }
    }
}
