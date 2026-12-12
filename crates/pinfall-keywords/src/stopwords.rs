//! 停用词资产：中英基础停用词与媒体套话，全部来自 `assets/stopwords/`。
//!
//! 禁止把停用词硬编码进源码：资产随二进制内嵌，修改资产即生效，便于人工审查。

use std::collections::BTreeSet;

use crate::tokenize::is_han;

const ZH_ASSET: &str = include_str!("../../../assets/stopwords/zh.txt");
const EN_ASSET: &str = include_str!("../../../assets/stopwords/en.txt");
const NEWS_ASSET: &str = include_str!("../../../assets/stopwords/news-extra.txt");

/// 停用词集合：中文按整词 + 单字符（仅用于 n-gram）两级过滤，英文按整词过滤。
#[derive(Debug, Clone, Default)]
pub struct StopWords {
    zh_words: BTreeSet<String>,
    zh_chars: BTreeSet<char>,
    en_words: BTreeSet<String>,
}

impl StopWords {
    /// 加载随二进制内嵌的三份资产。
    pub fn embedded() -> Self {
        Self::parse(ZH_ASSET, EN_ASSET, NEWS_ASSET)
    }

    /// 从三份资产文本解析。
    ///
    /// - 空行与 `#` 注释行忽略；
    /// - 含汉字的行进入中文表，单字符条目同时作为 n-gram 字符级过滤；
    /// - 含拉丁字母的行转小写后进入英文表。
    pub fn parse(zh: &str, en: &str, news: &str) -> Self {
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
        let stopwords = StopWords::parse("# 注释\n\n的\n我们\n", "the\n\n", "");
        assert!(stopwords.has_zh_particle("的确"));
        assert!(stopwords.is_zh_word("我们"));
        assert!(stopwords.is_en_word("the"));
    }
}
