//! 词项语言判定：whatlang 优先，短文本回退字符集规则与来源提示。
//!
//! 判定只服务分词路由，不参与 `KeywordSummary::lang` 的最终语义：词项语言由产生它的
//! 分词器决定（中文词项 `Lang::Zh`，拉丁词项取其词干算法对应的 `Lang`）。

use std::sync::OnceLock;

use pinfall_types::Lang;
use whatlang::{Detector, Lang as WhatlangLang};

/// 单篇文档的语言走向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocLang {
    /// 纯中文。
    Zh,
    /// 纯英文。
    En,
    /// 纯法语。
    Fr,
    /// 纯德语。
    De,
    /// 纯西班牙语。
    Es,
    /// 中英混排：两种分词器都跑取并集。
    Mixed,
    /// 字符集、whatlang 与来源提示都无法判定：同样双跑取并集。
    Unknown,
}

impl DocLang {
    /// 是否需要跑中文分词。
    pub fn runs_zh(self) -> bool {
        matches!(self, Self::Zh | Self::Mixed | Self::Unknown)
    }

    /// 是否需要跑英文分词（混排与未知按旧规则补英文）。
    pub fn runs_en(self) -> bool {
        matches!(self, Self::En | Self::Mixed | Self::Unknown)
    }

    /// 需要跑哪些拉丁语分词器（各自独立的词干算法与停用词表）。
    ///
    /// 混排与未知只跑英文：拉丁语种之间没有可靠回退关系，不能让一段无法识别的拉丁
    /// 文本同时被四套词干算法切碎。
    pub fn latin_langs(self) -> &'static [Lang] {
        match self {
            Self::Zh => &[],
            Self::En => &[Lang::En],
            Self::Fr => &[Lang::Fr],
            Self::De => &[Lang::De],
            Self::Es => &[Lang::Es],
            Self::Mixed | Self::Unknown => &[Lang::En],
        }
    }
}

/// 少于该字符数的文本 whatlang 置信度不可用，直接走字符集规则。
const SHORT_TEXT_CHARS: usize = 24;
/// 汉字占比高于该值视为中文（少量英文缩写不改变主语言）。
const ZH_DOMINANCE: f64 = 0.9;
/// 拉丁字母占比高于该值视为英文（少量汉字不改变主语言）。
const EN_DOMINANCE: f64 = 0.9;

/// 判定文本语言走向（不含来源提示）。
pub fn detect(text: &str) -> DocLang {
    detect_with_hint(text, Lang::Unknown)
}

/// 判定文本语言走向，拉丁文本无法可靠识别时退回来源侧 `lang_hint`。
///
/// 汉字优先：只要汉字符号占优就是中文，来源提示不覆盖它（中文源的英文标题仍按英文处理，
/// 反之法德西源的英文标题也不会被强行塞进对应词干算法——whatlang 可靠时以文本为准）。
pub fn detect_with_hint(text: &str, hint: Lang) -> DocLang {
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
            WhatlangLang::Fra => return DocLang::Fr,
            WhatlangLang::Deu => return DocLang::De,
            WhatlangLang::Spa => return DocLang::Es,
            _ => {}
        }
    }
    if han > 0 {
        return DocLang::Zh;
    }
    doc_lang(hint).unwrap_or(DocLang::En)
}

/// `Lang` → `DocLang`（仅纯语言，混排/未知没有对应变体）。
fn doc_lang(lang: Lang) -> Option<DocLang> {
    match lang {
        Lang::En => Some(DocLang::En),
        Lang::Fr => Some(DocLang::Fr),
        Lang::De => Some(DocLang::De),
        Lang::Es => Some(DocLang::Es),
        Lang::Zh | Lang::Unknown => None,
    }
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
    DETECTOR.get_or_init(|| {
        Detector::with_allowlist(vec![
            WhatlangLang::Cmn,
            WhatlangLang::Eng,
            WhatlangLang::Fra,
            WhatlangLang::Deu,
            WhatlangLang::Spa,
        ])
    })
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
        assert_eq!(DocLang::Mixed.latin_langs(), &[Lang::En]);
        assert_eq!(DocLang::Unknown.latin_langs(), &[Lang::En]);
        assert!(DocLang::Zh.latin_langs().is_empty());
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

    #[test]
    fn european_languages_are_detected_from_text() {
        assert_eq!(
            detect("Le Sénat français adopte définitivement le projet de budget"),
            DocLang::Fr
        );
        assert_eq!(
            detect("Der Bundestag hat den Haushalt der Bundesregierung beschlossen"),
            DocLang::De
        );
        assert_eq!(
            detect("El Congreso de los Diputados aprueba el presupuesto general"),
            DocLang::Es
        );
    }

    #[test]
    fn short_latin_text_falls_back_to_the_source_hint() {
        // 短标题 whatlang 不可信：法德西只能靠来源提示，不许猜成英文。
        assert_eq!(detect_with_hint("Budget 2027", Lang::Fr), DocLang::Fr);
        assert_eq!(detect_with_hint("Haushalt 2027", Lang::De), DocLang::De);
        assert_eq!(detect_with_hint("Presupuesto 2027", Lang::Es), DocLang::Es);
        // 没有提示时的旧行为：拉丁短文本按英文处理。
        assert_eq!(detect_with_hint("Budget 2027", Lang::Unknown), DocLang::En);
        // 中文文本不受来源提示影响。
        assert_eq!(detect_with_hint("地震", Lang::Fr), DocLang::Zh);
    }

    #[test]
    fn every_latin_doc_lang_maps_to_one_tokenizer() {
        for (doc_lang, lang) in [
            (DocLang::En, Lang::En),
            (DocLang::Fr, Lang::Fr),
            (DocLang::De, Lang::De),
            (DocLang::Es, Lang::Es),
        ] {
            assert_eq!(doc_lang.latin_langs(), &[lang]);
            assert!(!doc_lang.runs_zh(), "{doc_lang:?} 不应跑中文分词");
            assert_eq!(doc_lang.runs_en(), lang == Lang::En);
        }
    }
}
