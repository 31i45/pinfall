//! 词项语言判定：whatlang 优先，短文本回退字符集规则，不确定时中英双跑取并集。
//!
//! 判定只服务分词路由，不参与 `KeywordSummary::lang` 的最终语义：词项语言由产生它的
//! 分词器决定（中文词项 `Lang::Zh`，英文词项 `Lang::En`）。

use std::sync::OnceLock;

use whatlang::{Detector, Lang as WhatlangLang};

/// 单篇文档的语言走向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocLang {
    /// 纯中文。
    Zh,
    /// 纯英文。
    En,
    /// 中英混排：两种分词器都跑取并集。
    Mixed,
    /// 字符集与 whatlang 都无法判定：同样双跑取并集。
    Unknown,
}

impl DocLang {
    /// 是否需要跑中文分词。
    pub fn runs_zh(self) -> bool {
        matches!(self, Self::Zh | Self::Mixed | Self::Unknown)
    }

    /// 是否需要跑英文分词。
    pub fn runs_en(self) -> bool {
        matches!(self, Self::En | Self::Mixed | Self::Unknown)
    }
}

/// 少于该字符数的文本 whatlang 置信度不可用，直接走字符集规则。
const SHORT_TEXT_CHARS: usize = 24;
/// 汉字占比高于该值视为中文（少量英文缩写不改变主语言）。
const ZH_DOMINANCE: f64 = 0.9;
/// 拉丁字母占比高于该值视为英文（少量汉字不改变主语言）。
const EN_DOMINANCE: f64 = 0.9;

/// 判定文本语言走向。
pub fn detect(text: &str) -> DocLang {
    let (han, latin) = script_counts(text);
    let total = han + latin;
    if total == 0 {
        return DocLang::Unknown;
    }
    if han > 0 && latin > 0 {
        let zh_ratio = han as f64 / total as f64;
        if zh_ratio >= ZH_DOMINANCE {
            return DocLang::Zh;
        }
        if zh_ratio <= 1.0 - EN_DOMINANCE {
            return DocLang::En;
        }
        return DocLang::Mixed;
    }
    if total >= SHORT_TEXT_CHARS
        && let Some(info) = detector().detect(text)
        && info.is_reliable()
    {
        match info.lang() {
            WhatlangLang::Cmn => return DocLang::Zh,
            WhatlangLang::Eng => return DocLang::En,
            _ => {}
        }
    }
    if han > 0 { DocLang::Zh } else { DocLang::En }
}

/// 汉字符与拉丁字母计数。
pub(crate) fn script_counts(text: &str) -> (usize, usize) {
    let mut han = 0usize;
    let mut latin = 0usize;
    for ch in text.chars() {
        if crate::tokenize::is_han(ch) {
            han += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    (han, latin)
}

fn detector() -> &'static Detector {
    static DETECTOR: OnceLock<Detector> = OnceLock::new();
    DETECTOR.get_or_init(|| Detector::with_allowlist(vec![WhatlangLang::Cmn, WhatlangLang::Eng]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_scripts_are_detected() {
        assert_eq!(detect("东京发生强烈地震"), DocLang::Zh);
        assert_eq!(detect("Tokyo earthquake hits the coast"), DocLang::En);
    }

    #[test]
    fn short_text_uses_charset_fallback() {
        assert_eq!(detect("地震"), DocLang::Zh);
        assert_eq!(detect("quake"), DocLang::En);
        assert_eq!(detect("2026"), DocLang::Unknown);
        assert_eq!(detect(""), DocLang::Unknown);
    }

    #[test]
    fn mixed_scripts_run_both_tokenizers() {
        assert_eq!(detect("美联储 Fed 加息"), DocLang::Mixed);
        assert_eq!(detect("iPhone 发布会"), DocLang::Mixed);
        assert_eq!(detect("COVID-19 疫苗"), DocLang::Mixed);
        assert!(DocLang::Mixed.runs_zh() && DocLang::Mixed.runs_en());
        assert!(DocLang::Unknown.runs_zh() && DocLang::Unknown.runs_en());
        assert!(DocLang::Zh.runs_zh() && !DocLang::Zh.runs_en());
        assert!(!DocLang::En.runs_zh() && DocLang::En.runs_en());
    }

    #[test]
    fn dominant_script_wins_over_acronyms() {
        assert_eq!(
            detect("日本东京都今日发生强烈地震并发布海啸预警"),
            DocLang::Zh
        );
        assert_eq!(
            detect("Breaking news from Tokyo about the earthquake and tsunami"),
            DocLang::En
        );
    }

    #[test]
    fn long_han_text_is_reliable_chinese() {
        let text = "国务院新闻办公室今日举行新闻发布会介绍最新情况并回答记者提问";
        assert_eq!(detect(text), DocLang::Zh);
    }
}
