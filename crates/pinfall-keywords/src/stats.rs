//! 语料统计：TF/DF、TF-IDF 与相对基线的突增率。
//!
//! 所有统计量在写出前调用 [`round4`] 量化到 4 位小数，排序一律走契约层
//! [`cmp_keywords`]，保证同一输入的输出字节级可复现。

use std::collections::{BTreeMap, BTreeSet};

use chrono::Duration;
use pinfall_types::{
    AnchoredDocument, KeywordConfig, KeywordSet, KeywordSummary, Lang, PlaceId, Window,
    cmp_keywords, round4,
};

use crate::tokenize::{TermCounts, Tokenizer};

struct DocumentTerms {
    terms: TermCounts,
    places: Vec<PlaceId>,
}

/// 计算窗口关键词集。
pub(crate) fn compute(
    tokenizer: &Tokenizer<'_>,
    docs: &[AnchoredDocument],
    window: &Window,
    config: &KeywordConfig,
) -> KeywordSet {
    let baseline_start = window.start_utc - Duration::days(i64::from(config.burst_baseline_days));
    let mut current: Vec<DocumentTerms> = Vec::new();
    let mut baseline_tf: BTreeMap<String, u32> = BTreeMap::new();
    let mut baseline_docs: u32 = 0;

    for anchored in docs {
        let published = anchored.doc.published_at;
        // 缺发布时间的文档无法归入历史基线，按当前窗口处理。
        let in_current = published.is_none_or(|at| window.contains(at));
        let in_baseline = published.is_some_and(|at| at >= baseline_start && at < window.start_utc);
        if !in_current && !in_baseline {
            continue;
        }
        let (_, terms) = tokenizer.document_terms(&anchored.doc);
        if in_baseline {
            baseline_docs = baseline_docs.saturating_add(1);
            for (term, entry) in &terms {
                let slot = baseline_tf.entry(term.clone()).or_insert(0);
                *slot = slot.saturating_add(entry.tf);
            }
        }
        if in_current {
            let mut places: Vec<PlaceId> = anchored
                .places
                .iter()
                .map(|mention| mention.place.clone())
                .collect();
            places.sort();
            places.dedup();
            current.push(DocumentTerms { terms, places });
        }
    }

    let total_docs = u32::try_from(current.len()).unwrap_or(u32::MAX);
    if total_docs == 0 {
        return KeywordSet::empty(window.clone());
    }

    let mut tf: BTreeMap<String, u32> = BTreeMap::new();
    let mut df: BTreeMap<String, u32> = BTreeMap::new();
    let mut lang: BTreeMap<String, Lang> = BTreeMap::new();
    let mut places: BTreeMap<String, BTreeSet<PlaceId>> = BTreeMap::new();
    let mut place_tf: BTreeMap<String, BTreeMap<PlaceId, u32>> = BTreeMap::new();
    let mut surfaces: BTreeMap<String, BTreeMap<String, u32>> = BTreeMap::new();
    for doc in &current {
        for (term, entry) in &doc.terms {
            *tf.entry(term.clone()).or_insert(0) += entry.tf;
            let doc_frequency = df.entry(term.clone()).or_insert(0);
            *doc_frequency = doc_frequency.saturating_add(1);
            lang.entry(term.clone()).or_insert(entry.lang);
            let slot = surfaces.entry(term.clone()).or_default();
            for (surface, count) in &entry.surfaces {
                let votes = slot.entry(surface.clone()).or_insert(0);
                *votes = votes.saturating_add(*count);
            }
            if !doc.places.is_empty() {
                places
                    .entry(term.clone())
                    .or_default()
                    .extend(doc.places.iter().cloned());
                for place in &doc.places {
                    let local = place_tf
                        .entry(term.clone())
                        .or_default()
                        .entry(place.clone())
                        .or_insert(0);
                    *local = local.saturating_add(entry.tf);
                }
            }
        }
    }

    let max_tf = tf.values().copied().max().unwrap_or(1).max(1);
    let idf_scale = (f64::from(total_docs) + 1.0).ln();
    let mut rows: Vec<(String, KeywordSummary, BTreeMap<PlaceId, u32>)> = df
        .iter()
        .filter(|(_, term_df)| **term_df >= config.min_df)
        .map(|(term, term_df)| {
            let term_tf = tf[term];
            let idf =
                ((f64::from(total_docs) + 1.0) / (f64::from(*term_df) + 1.0)).ln() / idf_scale;
            let tf_idf = round4((f64::from(term_tf) / f64::from(max_tf) * idf) as f32);
            let baseline_count = baseline_tf.get(term).copied().unwrap_or(0);
            let burst = round4(burst_rate(
                term_tf,
                total_docs,
                baseline_count,
                baseline_docs,
            ));
            let term_places = places
                .get(term)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            let term_place_tf = place_tf.get(term).cloned().unwrap_or_default();
            let display = surfaces
                .get(term)
                .and_then(primary_surface)
                .unwrap_or(term.as_str())
                .to_owned();
            (
                term.clone(),
                KeywordSummary {
                    term: display,
                    lang: lang[term],
                    tf: term_tf,
                    df: *term_df,
                    tf_idf,
                    burst,
                    places: term_places,
                },
                term_place_tf,
            )
        })
        .collect();

    rows.sort_by(|a, b| cmp_keywords(&a.1, &b.1));
    rows.truncate(config.max_terms);
    let (keywords, place_tf): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .map(|(_, summary, counts)| (summary, counts.into_iter().collect::<Vec<_>>()))
        .unzip();

    KeywordSet {
        window: window.clone(),
        keywords,
        place_tf,
    }
}

/// 展示词形：出现次数最多者，并列取字典序最小；无候选时退回统计词项。
fn primary_surface(counts: &BTreeMap<String, u32>) -> Option<&str> {
    counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(surface, _)| surface.as_str())
}

/// 突增率：当前窗口每文档词频相对基线的提升倍数，0 表示无突增或无基线。
///
/// 两侧都做 +1/+2 的拉普拉斯平滑，避免小样本与零频导致的除零和虚假无穷。
fn burst_rate(tf: u32, docs: u32, baseline_tf: u32, baseline_docs: u32) -> f32 {
    if baseline_docs == 0 {
        return 0.0;
    }
    let current_rate = (f64::from(tf) + 1.0) / (f64::from(docs) + 2.0);
    let baseline_rate = (f64::from(baseline_tf) + 1.0) / (f64::from(baseline_docs) + 2.0);
    let ratio = current_rate / baseline_rate;
    if !ratio.is_finite() || ratio <= 1.0 {
        0.0
    } else {
        (ratio - 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_is_zero_without_baseline() {
        assert_eq!(burst_rate(10, 5, 0, 0), 0.0);
    }

    #[test]
    fn burst_grows_when_frequency_rises() {
        let burst = burst_rate(4, 2, 1, 2);
        assert!(burst > 0.0, "burst = {burst}");
        assert!((burst - 1.5).abs() < 0.01, "burst = {burst}");
    }

    #[test]
    fn burst_is_zero_when_frequency_is_flat_or_lower() {
        assert_eq!(burst_rate(1, 2, 1, 2), 0.0);
        assert_eq!(burst_rate(0, 2, 4, 2), 0.0);
    }
}
