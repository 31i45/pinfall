//! 热度计算核心：分项统计 → 归一化 → 加权融合 → 窗口 min-max → 状态判定。
//!
//! 全部计算是纯函数：不读取文件、不访问网络、不依赖系统时钟；`generated_at` 取窗口
//! 右边界，保证「同一输入重复运行字节一致」。
//!
//! 五项分项的归一化方式：
//!
//! | 分项 | 原始量 | 归一化 |
//! |---|---|---|
//! | `coverage` | 地点内报道数 | 窗口内 min-max |
//! | `sources` | 独立域名数 | 窗口内 min-max |
//! | `velocity` | 相对 28 天基线的 z-score | 用 `[fade_z, erupt_z]` 线性映射到 `[0,1]` |
//! | `recency` | 报道时刻的半衰期衰减均值 | 天然位于 `[0,1]` |
//! | `concentration` | Top1 关键词词频占比（无关键词时用来源集中度） | 天然位于 `[0,1]` |
//!
//! 融合分 `score = Σ weight_i × component_i`，再在窗口内做第二次 min-max 得到 `heat`。
//! 退化情形（只有一个地点或所有地点同分）约定为 `1.0`：集合内全部并列最高。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_types::{
    AlgoVersion, Baseline, Breakdown, Error, HeatCell, HeatConfig, HeatEngine, HeatField,
    HeatInput, HotState, PlaceBaseline, PlaceId, Result, SCHEMA_VERSION, StateThresholds, Trend,
    Window, quantize, sort_cells,
};

use crate::state;

/// 每个地点最多保留的 Top 关键词数量。
pub const TOP_KEYWORDS_PER_CELL: usize = 3;

/// 线性加权融合的热度引擎。
#[derive(Debug, Clone, Copy, Default)]
pub struct LinearHeatEngine;

impl HeatEngine for LinearHeatEngine {
    fn compute(&self, input: &HeatInput, config: &HeatConfig) -> Result<HeatField> {
        compute(input, config)
    }
}

/// 计算一个窗口的 [`HeatField`]。
///
/// 空输入返回合法空场（`cells` 为空），不是错误。
pub fn compute(input: &HeatInput, config: &HeatConfig) -> Result<HeatField> {
    config.validate()?;

    let window = input.window.clone();
    let half_life_seconds =
        window.duration().num_seconds() as f64 * f64::from(config.half_life_ratio);

    let places = accumulate(input, &window, half_life_seconds)?;
    let rows = finalize_rows(&input.baseline, places, &config.state);

    let coverage_norm = min_max(
        &rows
            .iter()
            .map(|row| f64::from(row.coverage))
            .collect::<Vec<_>>(),
    );
    let sources_norm = min_max(
        &rows
            .iter()
            .map(|row| f64::from(row.sources))
            .collect::<Vec<_>>(),
    );

    let weights = &config.weights;
    let mut cells = Vec::with_capacity(rows.len());
    let mut scores = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        let coverage = quantize(clamp01(coverage_norm[index]));
        let sources = quantize(clamp01(sources_norm[index]));
        let velocity_z = quantize(row.velocity_z);
        let velocity = quantize(clamp01(velocity_norm(velocity_z, &config.state)));
        let recency = quantize(clamp01(row.recency));
        let concentration_raw = quantize(row.concentration_raw.max(0.0));
        let concentration = quantize(clamp01(concentration_raw));

        let score = f64::from(weights.coverage) * f64::from(coverage)
            + f64::from(weights.sources) * f64::from(sources)
            + f64::from(weights.velocity) * f64::from(velocity)
            + f64::from(weights.recency) * f64::from(recency)
            + f64::from(weights.concentration) * f64::from(concentration);
        scores.push(score);

        cells.push(HeatCell {
            place: row.place,
            name_en: row.name_en,
            name_zh: row.name_zh,
            lat: quantize(row.lat),
            lon: quantize(row.lon),
            heat: 0.0,
            breakdown: Breakdown {
                coverage,
                sources,
                velocity,
                recency,
                concentration,
                coverage_raw: row.coverage,
                sources_raw: row.sources,
                velocity_z,
                concentration_raw,
            },
            top_keywords: row.top_keywords,
            state: HotState::Unknown,
            trend: Trend::Flat,
            doc_count: row.coverage,
            independent_sources: row.sources,
        });
    }

    let heat = min_max(&scores);
    for (cell, value) in cells.iter_mut().zip(heat) {
        cell.heat = quantize(clamp01(value));
    }
    sort_cells(&mut cells);

    let current_top: BTreeSet<PlaceId> = cells
        .iter()
        .take(config.state.top_k)
        .map(|cell| cell.place.clone())
        .collect();
    let previous_top: BTreeSet<PlaceId> = if input.baseline.window_samples == 0 {
        // 没有上一窗口明细时只关闭迁移判定，不能再用整段基线均值伪造排名。
        current_top.clone()
    } else {
        input
            .baseline
            .previous_ranking
            .iter()
            .take(config.state.top_k)
            .cloned()
            .collect()
    };
    for cell in &mut cells {
        let baseline = input.baseline.stat(&cell.place);
        let z = cell.breakdown.velocity_z;
        cell.state = state::classify(
            z,
            baseline.as_ref(),
            current_top.contains(&cell.place),
            previous_top.contains(&cell.place),
            &config.state,
        );
        cell.trend = state::trend(z);
    }

    let field = HeatField {
        schema: SCHEMA_VERSION,
        algo_version: AlgoVersion::current().to_string(),
        window,
        generated_at: input.window.end_utc.to_owned(),
        cells,
        keywords: input.keywords.keywords.clone(),
    };
    field.validate()?;
    Ok(field)
}

/// 单个地点的累加器；域名借用输入 URL，避免额外分配。
struct PlaceAcc<'a> {
    name_en: String,
    name_zh: String,
    lat: f32,
    lon: f32,
    doc_count: u32,
    recency_sum: f64,
    recency_docs: u32,
    hosts: Vec<&'a str>,
    keyword_tf_sum: u64,
    keyword_tf_max: u64,
    top_keywords: Vec<u32>,
}

/// 按地点聚合报道数、独立域名、时间衰减与关键词。
fn accumulate<'a>(
    input: &'a HeatInput,
    window: &Window,
    half_life_seconds: f64,
) -> Result<BTreeMap<PlaceId, PlaceAcc<'a>>> {
    let mut places: BTreeMap<PlaceId, PlaceAcc<'a>> = BTreeMap::new();

    for doc in &input.docs {
        let host = host_of(&doc.doc.canonical_url).ok_or_else(|| {
            Error::InvalidConfig(format!(
                "文档 {} 的 URL 缺少主机名：{}",
                doc.doc.id, doc.doc.canonical_url
            ))
        })?;

        for (position, mention) in doc.places.iter().enumerate() {
            // 同一文档对同一地点只计一次，保留置信度最高的首次提及。
            if doc.places[..position]
                .iter()
                .any(|earlier| earlier.place == mention.place)
            {
                continue;
            }
            if mention.name_en.is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 缺少英文名",
                    mention.place.display_token()
                )));
            }

            let acc = places
                .entry(mention.place.clone())
                .or_insert_with(|| PlaceAcc {
                    name_en: mention.name_en.clone(),
                    name_zh: mention.name_zh.clone(),
                    lat: mention.lat,
                    lon: mention.lon,
                    doc_count: 0,
                    recency_sum: 0.0,
                    recency_docs: 0,
                    hosts: Vec::new(),
                    keyword_tf_sum: 0,
                    keyword_tf_max: 0,
                    top_keywords: Vec::new(),
                });
            acc.doc_count += 1;
            acc.hosts.push(host);
            if let Some(published_at) = doc.doc.published_at {
                let age_seconds = (window.end_utc - published_at).num_seconds().max(0) as f64;
                acc.recency_sum += 0.5_f64.powf(age_seconds / half_life_seconds);
                acc.recency_docs += 1;
            }
        }
    }

    for (index, keyword) in input.keywords.keywords.iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| Error::InvalidConfig("关键词数量超过 u32 上限".to_owned()))?;
        for place in &keyword.places {
            if let Some(acc) = places.get_mut(place) {
                if let Some(tf) = input.keywords.local_tf(index, place) {
                    let tf = u64::from(tf);
                    acc.keyword_tf_sum += tf;
                    acc.keyword_tf_max = acc.keyword_tf_max.max(tf);
                }
                if acc.top_keywords.len() < TOP_KEYWORDS_PER_CELL {
                    acc.top_keywords.push(index);
                }
            }
        }
    }

    Ok(places)
}

/// 归一化前的单地点原始量。
struct RawRow {
    place: PlaceId,
    name_en: String,
    name_zh: String,
    lat: f32,
    lon: f32,
    coverage: u32,
    sources: u16,
    velocity_z: f32,
    recency: f32,
    concentration_raw: f32,
    top_keywords: Vec<u32>,
}

fn finalize_rows(
    baseline: &Baseline,
    places: BTreeMap<PlaceId, PlaceAcc<'_>>,
    thresholds: &StateThresholds,
) -> Vec<RawRow> {
    places
        .into_iter()
        .map(|(place, mut acc)| {
            acc.hosts.sort_unstable();
            let (unique_sources, top_source_run) = unique_and_top_run(&acc.hosts);
            let sources = u16::try_from(unique_sources).unwrap_or(u16::MAX);
            let recency = if acc.recency_docs == 0 {
                0.0
            } else {
                (acc.recency_sum / f64::from(acc.recency_docs)) as f32
            };
            // 关键词可用时用 Top1 词频占比；否则退化为来源集中度。
            let concentration_raw = if acc.keyword_tf_sum > 0 {
                (acc.keyword_tf_max as f64 / acc.keyword_tf_sum as f64) as f32
            } else {
                (top_source_run as f64 / f64::from(acc.doc_count)) as f32
            };
            let stats = baseline.stat(&place);
            RawRow {
                velocity_z: baseline_z(stats.as_ref(), acc.doc_count, thresholds),
                place,
                name_en: acc.name_en,
                name_zh: acc.name_zh,
                lat: acc.lat,
                lon: acc.lon,
                coverage: acc.doc_count,
                sources,
                recency: recency.clamp(0.0, 1.0),
                concentration_raw,
                top_keywords: acc.top_keywords,
            }
        })
        .collect()
}

/// z-score：`(coverage - mean) / std`。零方差且数值改变时饱和到配置的状态阈值，
/// 不再把稳定历史后的真实突增或消退误报成 `Flat`。
fn baseline_z(
    baseline: Option<&PlaceBaseline>,
    coverage: u32,
    thresholds: &StateThresholds,
) -> f32 {
    let Some(stats) = baseline else {
        return 0.0;
    };
    if stats.samples == 0 || stats.std_coverage < 0.0 || !stats.std_coverage.is_finite() {
        return 0.0;
    }
    let delta = f64::from(coverage) - f64::from(stats.mean_coverage);
    if stats.std_coverage == 0.0 {
        if delta > 0.0 {
            return thresholds.erupt_z;
        }
        if delta < 0.0 {
            return thresholds.fade_z;
        }
        return 0.0;
    }
    (delta / f64::from(stats.std_coverage)) as f32
}

/// 将 z-score 线性映射到 `[0,1]`：`fade_z → 0`、`erupt_z → 1`，中心不再强设为 0.5。
fn velocity_norm(z: f32, thresholds: &StateThresholds) -> f32 {
    let span = f64::from(thresholds.erupt_z) - f64::from(thresholds.fade_z);
    let normalized = (f64::from(z) - f64::from(thresholds.fade_z)) / span;
    normalized as f32
}

/// 窗口内 min-max；所有值相等（含单元素）时全部取 1.0。
fn min_max(values: &[f64]) -> Vec<f32> {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for value in values {
        min = min.min(*value);
        max = max.max(*value);
    }
    if max <= min {
        return vec![1.0; values.len()];
    }
    let span = max - min;
    values
        .iter()
        .map(|value| ((*value - min) / span) as f32)
        .collect()
}

fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// 已排序域名列表中的去重数与最大同域连续段长度。
fn unique_and_top_run(hosts: &[&str]) -> (usize, usize) {
    let mut unique = 0usize;
    let mut best = 0usize;
    let mut run = 0usize;
    let mut previous: Option<&str> = None;
    for host in hosts {
        if previous == Some(*host) {
            run += 1;
        } else {
            unique += 1;
            run = 1;
            previous = Some(*host);
        }
        best = best.max(run);
    }
    (unique, best)
}

/// 从规范化 URL 提取用于去重的主机名（已由采集层统一小写）。
///
/// 用字节扫描而非模式匹配：10 万文档量级下，字符模式的匹配开销不可忽略。
fn host_of(url: &str) -> Option<&str> {
    let bytes = url.as_bytes();
    let mut scheme_end = 0;
    while scheme_end + 2 < bytes.len()
        && !(bytes[scheme_end] == b':'
            && bytes[scheme_end + 1] == b'/'
            && bytes[scheme_end + 2] == b'/')
    {
        scheme_end += 1;
    }
    if scheme_end + 2 >= bytes.len() {
        return None;
    }

    let authority_start = scheme_end + 3;
    let mut authority_end = authority_start;
    while authority_end < bytes.len() && !matches!(bytes[authority_end], b'/' | b'?' | b'#') {
        authority_end += 1;
    }
    let authority = &url[authority_start..authority_end];

    let authority_bytes = authority.as_bytes();
    let mut host_start = 0;
    for index in (0..authority_bytes.len()).rev() {
        if authority_bytes[index] == b'@' {
            host_start = index + 1;
            break;
        }
    }
    let authority = &authority[host_start..];

    let host = if let Some(inner) = authority.strip_prefix('[') {
        &inner[..inner.find(']')?]
    } else {
        match authority.find(':') {
            Some(port) => &authority[..port],
            None => authority,
        }
    };

    let mut host = host;
    while let Some(stripped) = host.strip_suffix('.') {
        host = stripped;
    }
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_extraction_dedupes_www_and_ports() {
        assert_eq!(
            host_of("https://www.Example.com:8080/a"),
            Some("Example.com")
        );
        assert_eq!(
            host_of("https://news.example.com/a"),
            Some("news.example.com")
        );
        assert_eq!(host_of("https://[::1]:8080/a"), Some("::1"));
        assert_eq!(host_of("https://example.com./a"), Some("example.com"));
        assert_eq!(host_of("https://example.com"), Some("example.com"));
        assert_eq!(host_of("mailto:user@example.com"), None);
        assert_eq!(host_of("https:///a"), None);
    }

    #[test]
    fn unique_and_top_run_counts_runs() {
        let hosts = ["a", "a", "b", "b", "b", "c"];
        assert_eq!(unique_and_top_run(&hosts), (3, 3));
        assert_eq!(unique_and_top_run(&[]), (0, 0));
    }

    #[test]
    fn min_max_degenerate_is_one() {
        assert_eq!(min_max(&[7.0]), vec![1.0]);
        assert_eq!(min_max(&[2.0, 2.0, 2.0]), vec![1.0, 1.0, 1.0]);
        assert_eq!(min_max(&[0.0, 5.0]), vec![0.0, 1.0]);
    }

    #[test]
    fn baseline_z_handles_missing_and_zero_std() {
        let thresholds = HeatConfig::load_embedded().expect("内嵌配置合法").state;
        assert_eq!(baseline_z(None, 5, &thresholds), 0.0);
        let flat = PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 0.0,
            samples: 28,
        };
        assert_eq!(baseline_z(Some(&flat), 50, &thresholds), thresholds.erupt_z);
        assert_eq!(baseline_z(Some(&flat), 0, &thresholds), thresholds.fade_z);
        assert_eq!(baseline_z(Some(&flat), 10, &thresholds), 0.0);
        let stats = PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 2.0,
            samples: 28,
        };
        assert_eq!(baseline_z(Some(&stats), 14, &thresholds), 2.0);
    }
}
