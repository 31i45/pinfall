//! Pinfall 关键词层：中英法德西分词、DF/TF-IDF 与突增（Session S3）。
//!
//! # 流程
//!
//! ```text
//! AnchoredDocument ──► 语言判定（whatlang 中英法德西 + 字符集回退 + 来源 lang_hint）
//!                  ──► 中文 jieba 词项 ∪ 2–4 字 n-gram
//!                      拉丁词干（英/法/德/西各自 Snowball）∪ 相邻 2–3 词短语
//!                  ──► TF / DF / TF-IDF / 突增 ──► KeywordSet
//! ```
//!
//! # 约定
//!
//! - 语言路由见 [`crate::lang`]：混排与未知只跑中英两路，拉丁语种之间不互相兜底。
//! - 窗口内文档：`published_at` 落在窗口内，缺失发布时间按当前窗口处理；
//!   基线文档：`published_at` 落在 `[start - burst_baseline_days, start)`。
//! - `tf_idf = (tf / max_tf) * idf`，`idf = ln((N+1)/(df+1)) / ln(N+1)` ∈ `[0,1]`。
//! - `burst = max(0, 当前每文档词频 / 基线每文档词频 - 1)`，两侧 +1/+2 拉普拉斯平滑；
//!   无基线文档时恒为 0。
//! - 所有浮点写出前量化到 4 位小数，`keywords` 按 [`pinfall_types::cmp_keywords`] 排序。

mod lang;
mod stats;
mod stopwords;
mod tokenize;

pub use lang::{DocLang, detect as detect_lang};
pub use stopwords::StopWords;

use pinfall_types::{
    AnchoredDocument, HeatConfig, KeywordConfig, KeywordExtractor, KeywordSet, Lang,
    NormalizedDocument, Result, Window,
};

/// 单篇文档的一个候选词项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentTerm {
    /// 统计词项：中文原词或 n-gram，英文词干或词干短语。
    pub term: String,
    /// 展示词形：英文取出现最多的表层词形，中文与 `term` 相同。
    pub display: String,
    /// 产生该词项的分词器语言。
    pub lang: Lang,
    /// 文档内出现次数。
    pub tf: u32,
}

/// 单篇文档的候选词项（未经语料 DF 过滤），按词项字典序排列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentTerms {
    /// 语言走向。
    pub lang: DocLang,
    /// 候选词项。
    pub terms: Vec<DocumentTerm>,
}

/// 关键词抽取器：持有配置与内嵌停用词资产。
#[derive(Debug, Clone)]
pub struct Extractor {
    config: KeywordConfig,
    stopwords: StopWords,
}

impl Extractor {
    /// 以给定关键词配置构造，停用词取内嵌资产。
    pub fn new(config: KeywordConfig) -> Self {
        Self {
            config,
            stopwords: StopWords::embedded(),
        }
    }

    /// 以 `assets/heat.config.v1.json` 的关键词段构造。
    pub fn with_embedded_config() -> Result<Self> {
        Ok(Self::new(HeatConfig::load_embedded()?.keyword))
    }

    /// 当前配置。
    pub fn config(&self) -> &KeywordConfig {
        &self.config
    }

    /// 单篇文档的候选词项，供检查器展示与金样测试使用。
    pub fn document_terms(&self, doc: &NormalizedDocument) -> DocumentTerms {
        let (lang, counts) = self.tokenizer().document_terms(doc);
        let terms = counts
            .into_iter()
            .map(|(term, entry)| DocumentTerm {
                term,
                display: entry.primary_surface().to_owned(),
                lang: entry.lang,
                tf: entry.tf,
            })
            .collect();
        DocumentTerms { lang, terms }
    }

    fn tokenizer(&self) -> tokenize::Tokenizer<'_> {
        tokenize::Tokenizer::new(&self.stopwords, usize::from(self.config.ngram_max))
    }
}

impl KeywordExtractor for Extractor {
    /// 纯计算、确定性：同一输入输出字节一致的 `KeywordSet`。
    fn extract(&self, docs: &[AnchoredDocument], window: &Window) -> Result<KeywordSet> {
        Ok(stats::compute(
            &self.tokenizer(),
            docs,
            window,
            &self.config,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pinfall_types::{DocId, SourceId};

    fn doc(title: &str) -> NormalizedDocument {
        NormalizedDocument {
            id: DocId::from_url(title),
            source: SourceId::new("test.feed").expect("合法来源"),
            publisher: None,
            canonical_url: title.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            time_quality: pinfall_types::TimeQuality::BatchOnly,
            fetched_at: Utc::now(),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        }
    }

    #[test]
    fn document_terms_are_sorted_and_typed() {
        let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");
        let terms = extractor.document_terms(&doc("地震 earthquake 东京 Tokyo"));
        assert_eq!(terms.lang, DocLang::Mixed);
        let sorted: Vec<&str> = terms.terms.iter().map(|term| term.term.as_str()).collect();
        let mut expected = sorted.clone();
        expected.sort_unstable();
        assert_eq!(sorted, expected);
        assert!(
            terms
                .terms
                .iter()
                .any(|term| term.term == "地震" && term.lang == Lang::Zh)
        );
        assert!(
            terms
                .terms
                .iter()
                .any(|term| term.term == "earthquak" && term.lang == Lang::En)
        );
    }

    #[test]
    fn empty_window_returns_empty_set() {
        let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻");
        let window = Window::ending_at(end, pinfall_types::Granularity::Day).expect("合法窗口");
        let set = extractor.extract(&[], &window).expect("抽取成功");
        assert!(set.keywords.is_empty());
        assert_eq!(set.window, window);
    }
}
