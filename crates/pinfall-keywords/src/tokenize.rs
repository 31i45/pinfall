//! 分词：jieba-rs（中文）与 unicode-segmentation + Snowball 词干（英/法/德/西）。
//!
//! 中文候选 = jieba 词项 ∪ 词边界上的 2–4 字 n-gram；拉丁候选 = 词干 ∪ 相邻 2–3 词短语。
//! 两路都先做停用词过滤，语言走向由 [`crate::lang`] 决定；混排或未知时只跑中英两路，
//! 拉丁语种之间不互相兜底。
//!
//! n-gram 只在 jieba 词边界上生成：候选因此是「跨词组合」（如「强烈地震」），
//! 而不是词内碎片（如「京发」），既命中未收录复合词，也不污染词表。

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use jieba_rs::Jieba;
use pinfall_types::{Lang, NormalizedDocument, normalize_title};
use rust_stemmers::{Algorithm, Stemmer};
use unicode_segmentation::UnicodeSegmentation;

use crate::lang::{DocLang, detect_with_hint};
use crate::stopwords::StopWords;

/// 中文词项字符数上限（n-gram 固定 2–4 字）。
const ZH_WORD_MAX_CHARS: usize = 16;
/// 中文字符 n-gram 阶数范围。
const ZH_NGRAM_MIN: usize = 2;
const ZH_NGRAM_MAX: usize = 4;
/// 拉丁语短语最大词数。
const EN_PHRASE_MAX: usize = 3;
/// 语言判定采样字符数：whatlang 只需一个样本，避免长文全量扫描。
const DETECT_SAMPLE_CHARS: usize = 512;

thread_local! {
    /// jieba 词典构建代价高，按线程复用；`Tokenizer` 自身保持 `Send + Sync`。
    static JIEBA: Jieba = Jieba::new();
}

/// 单个候选词项：语种、文档内词频，以及表层词形候选（用于展示，不参与统计口径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermEntry {
    pub lang: Lang,
    pub tf: u32,
    /// 表层词形 → 文档内出现次数；至少一项，按次数降序、词形升序排列。
    pub surfaces: Vec<(String, u32)>,
}

impl TermEntry {
    /// 单表层词形（中文词项与短语之外的场合）。
    fn single(lang: Lang, tf: u32, surface: String) -> Self {
        Self {
            lang,
            tf,
            surfaces: vec![(surface, tf)],
        }
    }

    /// 展示用表层词形：出现次数最多者，并列取字典序最小。
    pub(crate) fn primary_surface(&self) -> &str {
        self.surfaces
            .first()
            .map(|(surface, _)| surface.as_str())
            .unwrap_or_default()
    }
}

/// 单篇文档的候选词项：`stem -> 统计与表层词形`。
pub(crate) type TermCounts = BTreeMap<String, TermEntry>;

/// 分词器：持有停用词与短语阶数配置。
pub(crate) struct Tokenizer<'a> {
    stopwords: &'a StopWords,
    phrase_max: usize,
}

impl<'a> Tokenizer<'a> {
    pub(crate) fn new(stopwords: &'a StopWords, phrase_max: usize) -> Self {
        Self {
            stopwords,
            phrase_max: phrase_max.clamp(2, EN_PHRASE_MAX),
        }
    }

    /// 文档候选词项：标题 + 摘要（如有），不做语料级 DF 过滤。
    pub(crate) fn document_terms(&self, doc: &NormalizedDocument) -> (DocLang, TermCounts) {
        let text = document_text(doc);
        // URL 只制造拉丁字母噪声，语言判定与分词前统一剔除。
        let cleaned = strip_urls(&text);
        // 拉丁语种靠 whatlang 识别，短标题回退来源侧 `lang_hint`（法/德/西不猜）。
        let lang = detect_with_hint(sample_text(&cleaned, DETECT_SAMPLE_CHARS), doc.lang);
        let mut terms = TermCounts::new();
        if lang.runs_zh() {
            self.collect_zh(&cleaned, &mut terms);
        }
        for latin in lang.latin_langs() {
            self.collect_latin(&cleaned, *latin, &mut terms);
        }
        (lang, terms)
    }

    fn collect_zh(&self, text: &str, out: &mut TermCounts) {
        // 借用原文切片做候选键，避免为每个重复片段分配字符串；哈希序不参与输出。
        let mut word_counts: HashMap<&str, u32> = HashMap::new();
        let mut token_starts: Vec<usize> = Vec::new();
        for token in jieba_tokens(text) {
            let word = token.word.trim();
            if word.chars().all(is_han) && !word.is_empty() {
                token_starts.push(token.byte_start);
            }
            if self.accept_zh_word(word) {
                *word_counts.entry(word).or_insert(0) += 1;
            }
        }

        let mut gram_counts: HashMap<&str, u32> = HashMap::new();
        for (run_start, run_end) in han_run_ranges(text) {
            let run = &text[run_start..run_end];
            let mut bounds: Vec<usize> = vec![0];
            for &start in &token_starts {
                if start > run_start && start < run_end {
                    bounds.push(start - run_start);
                }
            }
            bounds.push(run.len());
            let chars_before = char_offsets(run, &bounds);
            for (left, left_bound) in bounds.iter().enumerate() {
                // 至少跨越两个 jieba 词才构成跨词 n-gram。
                for right in (left + 2)..bounds.len() {
                    let width = chars_before[right] - chars_before[left];
                    if width > ZH_NGRAM_MAX {
                        break;
                    }
                    if width < ZH_NGRAM_MIN {
                        continue;
                    }
                    let gram = &run[*left_bound..bounds[right]];
                    if self.accept_zh_gram(gram) {
                        *gram_counts.entry(gram).or_insert(0) += 1;
                    }
                }
            }
        }

        // 同一字符串可能既是 jieba 词项又是 n-gram：取两者较大值，避免重复计数。
        let mut merged: BTreeMap<&str, u32> = word_counts.into_iter().collect();
        for (gram, count) in gram_counts {
            match merged.get_mut(gram) {
                Some(slot) => *slot = (*slot).max(count),
                None => {
                    merged.insert(gram, count);
                }
            }
        }
        for (term, tf) in merged {
            merge_max(out, term.to_owned(), Lang::Zh, tf, term.to_owned());
        }
    }

    /// 拉丁语分词：同一套「词干 ∪ 相邻短语」逻辑，按 `lang` 选词干算法与停用词表。
    fn collect_latin(&self, text: &str, lang: Lang, out: &mut TermCounts) {
        let stemmer = Stemmer::create(algorithm_for(lang));
        // 法语的撇号是省略（`l'Europe` → `l` + `Europe`），先当分隔符；
        // 其余语言保留原词，撇号在归一化时去掉（`government's` → `governments`）。
        let text: Cow<'_, str> = if lang == Lang::Fr {
            Cow::Owned(text.replace(['\'', '\u{2019}'], " "))
        } else {
            Cow::Borrowed(text)
        };
        // 原始词 → 词干 id（`None` 表示被过滤）；重复词只归一化与词干化一次。
        let mut cache: HashMap<&str, Option<u32>> = HashMap::new();
        let mut stems: Vec<String> = Vec::new();
        // 每个词干 id 的表层词形计数（借用原文切片，避免逐次分配）。
        let mut surfaces: Vec<BTreeMap<&str, u32>> = Vec::new();
        let mut sequence: Vec<u32> = Vec::new();
        for raw in text.unicode_words() {
            if !cache.contains_key(raw) {
                let value = self.stem_latin_word(raw, &stemmer, lang, &mut stems);
                cache.insert(raw, value);
            }
            let Some(id) = cache.get(raw).copied().flatten() else {
                continue;
            };
            let slot = id as usize;
            if surfaces.len() <= slot {
                surfaces.resize(slot + 1, BTreeMap::new());
            }
            // 键借用原文切片，避免逐次分配；归一化在汇总时统一做一次。
            *surfaces[slot].entry(raw).or_insert(0) += 1;
            sequence.push(id);
        }

        let mut word_counts = vec![0u32; stems.len()];
        for id in &sequence {
            word_counts[*id as usize] += 1;
        }
        for (id, count) in word_counts.iter().enumerate() {
            if *count > 0 {
                let entry = TermEntry {
                    lang,
                    tf: *count,
                    surfaces: normalized_surfaces(&surfaces[id]),
                };
                bump(out, stems[id].clone(), entry);
            }
        }

        // 短语用打包键排序计数：仅为唯一短语分配字符串，且输出序与容器哈希无关。
        let mut bigrams: Vec<u64> = Vec::with_capacity(sequence.len().saturating_sub(1));
        for window in sequence.windows(2) {
            bigrams.push((u64::from(window[0]) << 32) | u64::from(window[1]));
        }
        bigrams.sort_unstable();
        for run in bigrams.chunk_by(|a, b| a == b) {
            let key = run[0];
            let left = (key >> 32) as usize;
            let right = (key & u64::from(u32::MAX)) as usize;
            bump(
                out,
                format!("{} {}", stems[left], stems[right]),
                TermEntry::single(
                    lang,
                    run.len() as u32,
                    format!(
                        "{} {}",
                        primary_surface(&surfaces[left]),
                        primary_surface(&surfaces[right])
                    ),
                ),
            );
        }

        if self.phrase_max >= 3 {
            let mut trigrams: Vec<[u32; 3]> = Vec::with_capacity(sequence.len().saturating_sub(2));
            for window in sequence.windows(3) {
                trigrams.push([window[0], window[1], window[2]]);
            }
            trigrams.sort_unstable();
            for run in trigrams.chunk_by(|a, b| a == b) {
                let [first, second, third] = run[0];
                bump(
                    out,
                    format!(
                        "{} {} {}",
                        stems[first as usize], stems[second as usize], stems[third as usize]
                    ),
                    TermEntry::single(
                        lang,
                        run.len() as u32,
                        format!(
                            "{} {} {}",
                            primary_surface(&surfaces[first as usize]),
                            primary_surface(&surfaces[second as usize]),
                            primary_surface(&surfaces[third as usize])
                        ),
                    ),
                );
            }
        }
    }

    /// 归一化、停用词过滤与词干化；命中返回词干 id，被过滤返回 `None`。
    fn stem_latin_word(
        &self,
        raw: &str,
        stemmer: &Stemmer,
        lang: Lang,
        stems: &mut Vec<String>,
    ) -> Option<u32> {
        let lower = normalize_latin_word(raw);
        if !plain_latin_word(&lower) || self.stopwords.is_latin_word(lang, &lower) {
            return None;
        }
        let stem = stemmer.stem(&lower).into_owned();
        if stem.len() < 2 {
            return None;
        }
        let id = u32::try_from(stems.len()).unwrap_or(u32::MAX);
        stems.push(stem);
        Some(id)
    }

    fn accept_zh_word(&self, term: &str) -> bool {
        let chars = term.chars().count();
        (2..=ZH_WORD_MAX_CHARS).contains(&chars)
            && term.chars().all(is_han)
            && !self.stopwords.is_zh_word(term)
    }

    fn accept_zh_gram(&self, gram: &str) -> bool {
        !self.stopwords.is_zh_word(gram) && !self.stopwords.has_zh_particle(gram)
    }
}

/// 文档文本：规范化标题，附加规范化摘要。纯 ASCII 跳过 NFC（NFC 对 ASCII 是恒等）。
fn document_text(doc: &NormalizedDocument) -> String {
    let title = normalize_text(&doc.title);
    match doc.summary.as_deref() {
        Some(summary) if !summary.trim().is_empty() => {
            format!("{title} {}", normalize_text(summary))
        }
        _ => title,
    }
}

fn normalize_text(raw: &str) -> String {
    if raw.is_ascii() {
        pinfall_types::collapse_whitespace(raw)
    } else {
        normalize_title(raw)
    }
}

/// 取至多 `max_chars` 个字符的前缀，供语言判定采样。
fn sample_text(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((offset, _)) => &text[..offset],
        None => text,
    }
}

fn jieba_tokens(text: &str) -> Vec<jieba_rs::Token<'_>> {
    JIEBA.with(|jieba| jieba.cut(text, false))
}

fn bump(out: &mut TermCounts, term: String, entry: TermEntry) {
    match out.get_mut(&term) {
        Some(existing) => {
            existing.tf = existing.tf.saturating_add(entry.tf);
            merge_surfaces(&mut existing.surfaces, entry.surfaces);
        }
        None => {
            out.insert(term, entry);
        }
    }
}

fn merge_max(out: &mut TermCounts, term: String, lang: Lang, tf: u32, surface: String) {
    match out.get_mut(&term) {
        Some(existing) => {
            if tf > existing.tf {
                existing.tf = tf;
                existing.surfaces = vec![(surface, tf)];
            }
        }
        None => {
            out.insert(term, TermEntry::single(lang, tf, surface));
        }
    }
}

/// 表层词形归一化后汇总：按「次数降序、词形升序」排序，使展示词形与容器遍历序无关。
fn normalized_surfaces(counts: &BTreeMap<&str, u32>) -> Vec<(String, u32)> {
    let mut merged: BTreeMap<String, u32> = BTreeMap::new();
    for (raw, count) in counts {
        let slot = merged.entry(normalize_latin_word(raw)).or_insert(0);
        *slot = slot.saturating_add(*count);
    }
    let mut items: Vec<(String, u32)> = merged.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
}

fn merge_surfaces(into: &mut Vec<(String, u32)>, extra: Vec<(String, u32)>) {
    if extra.is_empty() {
        return;
    }
    let mut counts: BTreeMap<String, u32> = into.iter().cloned().collect();
    for (surface, count) in extra {
        let slot = counts.entry(surface).or_insert(0);
        *slot = slot.saturating_add(count);
    }
    let mut items: Vec<(String, u32)> = counts.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    *into = items;
}

/// 词干 id 的展示词形：出现次数最多者，并列取字典序最小。
fn primary_surface(counts: &BTreeMap<&str, u32>) -> String {
    normalized_surfaces(counts)
        .into_iter()
        .next()
        .map(|(surface, _)| surface)
        .unwrap_or_default()
}

/// 各边界处的字符序号；`bounds` 必须已按字节升序且落在字符边界上。
fn char_offsets(run: &str, bounds: &[usize]) -> Vec<usize> {
    let mut offsets = vec![0usize; bounds.len()];
    let mut cursor = 0usize;
    let mut seen = 0usize;
    for (offset, _) in run.char_indices() {
        while cursor < bounds.len() && bounds[cursor] == offset {
            offsets[cursor] = seen;
            cursor += 1;
        }
        seen += 1;
    }
    while cursor < bounds.len() {
        offsets[cursor] = seen;
        cursor += 1;
    }
    offsets
}

/// 小写归一化并去掉撇号（`government's` → `governments`），单次分配。
fn normalize_latin_word(raw: &str) -> String {
    raw.chars()
        .filter(|ch| *ch != '\'' && *ch != '\u{2019}')
        .flat_map(char::to_lowercase)
        .collect()
}

/// 语种对应的 Snowball 词干算法；中文不参与拉丁分词，按英文兜底。
fn algorithm_for(lang: Lang) -> Algorithm {
    match lang {
        Lang::Fr => Algorithm::French,
        Lang::De => Algorithm::German,
        Lang::Es => Algorithm::Spanish,
        Lang::En | Lang::Zh | Lang::Unknown => Algorithm::English,
    }
}

/// 只接受以字母为主体、含至少两个字母的词；纯数字、单位与混合编号被丢弃。
///
/// 字母判定用 `is_alphabetic`，因此德语变音、法语重音与西班牙语 ñ 都算字母。
fn plain_latin_word(token: &str) -> bool {
    let mut letters = 0usize;
    let mut digits = 0usize;
    for ch in token.chars() {
        if ch.is_alphabetic() {
            letters += 1;
        } else if ch.is_ascii_digit() {
            digits += 1;
        } else {
            return false;
        }
    }
    letters >= 2 && digits <= letters
}

/// 判断是否为汉字（含扩展 A/B/F 区与兼容区）。
pub(crate) fn is_han(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

/// 连续汉字片段的字节区间。
fn han_run_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if is_han(ch) {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            runs.push((begin, index));
        }
    }
    if let Some(begin) = start {
        runs.push((begin, text.len()));
    }
    runs
}

/// 去掉 `http(s)://` 与 `www.` 开头的 URL（到空白或汉字为止），避免域名碎片进入词表。
fn strip_urls(text: &str) -> String {
    const PREFIXES: [&str; 3] = ["https://", "http://", "www."];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = PREFIXES.iter().filter_map(|p| rest.find(p)).min() {
        out.push_str(&rest[..index]);
        out.push(' ');
        let tail = &rest[index..];
        let end = tail
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace() || is_han(*ch))
            .map(|(offset, _)| offset)
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokenizer() -> Tokenizer<'static> {
        static STOPWORDS: std::sync::OnceLock<StopWords> = std::sync::OnceLock::new();
        Tokenizer::new(STOPWORDS.get_or_init(StopWords::embedded), 3)
    }

    fn document(text: &str) -> NormalizedDocument {
        NormalizedDocument {
            id: pinfall_types::DocId::from_url(text),
            source: pinfall_types::SourceId::new("test.feed").expect("合法来源"),
            publisher: None,
            canonical_url: text.to_owned(),
            title: text.to_owned(),
            summary: None,
            published_at: None,
            time_quality: pinfall_types::TimeQuality::BatchOnly,
            fetched_at: chrono::Utc::now(),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        }
    }

    fn terms_of(text: &str) -> TermCounts {
        tokenizer().document_terms(&document(text)).1
    }

    /// 带来源语言提示的分词：短标题依赖 `lang_hint` 才能落到法/德/西分词器。
    fn terms_of_lang(text: &str, lang: Lang) -> TermCounts {
        let mut doc = document(text);
        doc.lang = lang;
        tokenizer().document_terms(&doc).1
    }

    #[test]
    fn chinese_terms_drop_stopwords_and_single_chars() {
        let terms = terms_of("东京发生强烈地震的报道");
        assert!(terms.contains_key("东京"), "{terms:?}");
        assert!(terms.contains_key("地震"), "{terms:?}");
        assert!(!terms.contains_key("的"));
        assert!(!terms.contains_key("报道"));
    }

    #[test]
    fn chinese_ngrams_span_word_boundaries_only() {
        let terms = terms_of("东京地震");
        assert!(terms.contains_key("东京"), "{terms:?}");
        assert!(terms.contains_key("地震"), "{terms:?}");
        assert!(terms.contains_key("东京地震"), "{terms:?}");
        assert!(
            !terms.contains_key("京地"),
            "词内碎片不得成为候选：{terms:?}"
        );
    }

    #[test]
    fn english_terms_are_lowercased_and_stemmed() {
        let terms = terms_of("Tokyo Earthquakes and Tsunami Warnings");
        assert!(terms.contains_key("tokyo"), "{terms:?}");
        assert!(terms.contains_key("earthquak"), "{terms:?}");
        assert!(terms.contains_key("warn"), "{terms:?}");
        assert!(terms.contains_key("tsunami"), "{terms:?}");
        assert!(!terms.contains_key("and"));
        assert!(!terms.contains_key("earthquakes"));
    }

    #[test]
    fn english_phrases_use_adjacent_content_words() {
        let terms = terms_of("earthquake warning issued for coastal japan");
        assert!(terms.contains_key("earthquak warn"), "{terms:?}");
        assert!(terms.contains_key("warn issu"), "{terms:?}");
        assert!(terms.contains_key("issu coastal"), "{terms:?}");
    }

    #[test]
    fn urls_are_stripped_before_tokenizing() {
        let terms = terms_of("地震速报 https://example.com/news/2026 东京");
        for junk in ["https", "example", "com", "news", "2026"] {
            assert!(!terms.contains_key(junk), "{junk} 不应保留：{terms:?}");
        }
        assert!(terms.contains_key("地震"));
        assert!(terms.contains_key("东京"));
    }

    #[test]
    fn numbers_and_units_are_dropped() {
        let terms = terms_of("5.2 magnitude earthquake M5.2");
        assert!(!terms.contains_key("5"));
        assert!(!terms.contains_key("m5"));
        assert!(terms.contains_key("magnitud"), "{terms:?}");
        assert!(terms.contains_key("earthquak"), "{terms:?}");
    }

    #[test]
    fn mixed_scripts_union_both_tokenizers() {
        let terms = terms_of("美联储 Fed 加息 50 个基点");
        assert!(terms.contains_key("美联储"), "{terms:?}");
        assert!(terms.contains_key("加息"), "{terms:?}");
        assert!(terms.contains_key("fed"), "{terms:?}");
        assert!(!terms.contains_key("50"));
    }

    #[test]
    fn english_display_prefers_most_frequent_surface() {
        let terms = terms_of("warnings warnings warning");
        let entry = terms.get("warn").expect("词干应存在");
        assert_eq!(entry.tf, 3);
        assert_eq!(entry.primary_surface(), "warnings");
    }

    #[test]
    fn english_display_ties_pick_smallest_surface() {
        let terms = terms_of("company companies");
        let entry = terms.get("compani").expect("词干应存在");
        assert_eq!(entry.primary_surface(), "companies");
    }

    #[test]
    fn english_phrases_display_surface_words() {
        let terms = terms_of("earthquake warnings issued");
        let entry = terms.get("earthquak warn").expect("短语词项应存在");
        assert_eq!(entry.surfaces.len(), 1);
        assert_eq!(entry.primary_surface(), "earthquake warnings");
    }

    #[test]
    fn punctuation_wrapped_words_keep_their_terms() {
        let terms = terms_of("「地震」预警：东京（日本）");
        for expected in ["地震", "预警", "东京", "日本"] {
            assert!(terms.contains_key(expected), "{expected} 缺失：{terms:?}");
        }
    }

    #[test]
    fn french_terms_use_french_stemming_and_stopwords() {
        let terms = terms_of_lang("Le Sénat adopte le budget après les débats", Lang::Fr);
        assert!(terms.contains_key("sénat"), "{terms:?}");
        assert!(terms.contains_key("budget"), "{terms:?}");
        assert!(terms.contains_key("adopt"), "{terms:?}");
        assert!(terms.contains_key("débat"), "{terms:?}");
        assert!(!terms.contains_key("le"), "{terms:?}");
        assert!(!terms.contains_key("les"), "{terms:?}");
        assert!(!terms.contains_key("après"), "{terms:?}");
        assert!(
            terms.values().all(|entry| entry.lang == Lang::Fr),
            "法语词项必须标 Lang::Fr：{terms:?}"
        );
    }

    #[test]
    fn french_elision_splits_words_instead_of_gluing_them() {
        let terms = terms_of_lang("L'Europe et l'Asie se réunissent", Lang::Fr);
        assert!(terms.contains_key("europ"), "{terms:?}");
        assert!(terms.contains_key("asi"), "{terms:?}");
        assert!(!terms.contains_key("leurope"), "{terms:?}");
        assert!(!terms.contains_key("et"), "{terms:?}");
    }

    #[test]
    fn german_terms_use_german_stemming_and_stopwords() {
        let terms = terms_of_lang(
            "Der Bundestag beschließt den Haushalt nach langen Verhandlungen",
            Lang::De,
        );
        assert!(terms.contains_key("bundestag"), "{terms:?}");
        assert!(terms.contains_key("haushalt"), "{terms:?}");
        assert!(!terms.contains_key("der"), "{terms:?}");
        assert!(!terms.contains_key("den"), "{terms:?}");
        assert!(!terms.contains_key("nach"), "{terms:?}");
        assert!(
            terms.values().all(|entry| entry.lang == Lang::De),
            "德语词项必须标 Lang::De：{terms:?}"
        );
    }

    #[test]
    fn spanish_terms_use_spanish_stemming_and_stopwords() {
        let terms = terms_of_lang(
            "El Congreso aprueba el presupuesto tras largas negociaciones",
            Lang::Es,
        );
        assert!(terms.contains_key("congres"), "{terms:?}");
        assert!(terms.contains_key("presupuest"), "{terms:?}");
        assert!(!terms.contains_key("el"), "{terms:?}");
        assert!(!terms.contains_key("tras"), "{terms:?}");
        assert!(
            terms.values().all(|entry| entry.lang == Lang::Es),
            "西语词项必须标 Lang::Es：{terms:?}"
        );
    }

    #[test]
    fn latin_source_hint_selects_the_tokenizer_for_short_titles() {
        // 同一段短标题：来源提示决定词干算法，三语结果互不相同且都带正确语种。
        let fr = terms_of_lang("Budget 2027", Lang::Fr);
        let de = terms_of_lang("Budget 2027", Lang::De);
        let en = terms_of_lang("Budget 2027", Lang::En);
        assert!(fr.values().all(|entry| entry.lang == Lang::Fr), "{fr:?}");
        assert!(de.values().all(|entry| entry.lang == Lang::De), "{de:?}");
        assert!(en.values().all(|entry| entry.lang == Lang::En), "{en:?}");
    }

    #[test]
    fn unknown_latin_text_still_runs_english_only() {
        let terms = terms_of_lang("Tokyo earthquake tsunami warning", Lang::Unknown);
        assert!(
            terms.values().all(|entry| entry.lang == Lang::En),
            "未知语言只跑英文分词，不得同时套四套词干：{terms:?}"
        );
        assert!(terms.contains_key("earthquak"), "{terms:?}");
    }
}
