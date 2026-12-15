//! 热度计算核心：分项统计 → 归一化 → 加权融合 → 窗口归一化 → 状态判定。
//!
//! 全部计算是纯函数：不读取文件、不访问网络、不依赖系统时钟；`generated_at` 取窗口
//! 右边界，保证「同一输入重复运行字节一致」。
//!
//! 五项分项的归一化方式：
//!
//! | 分项 | 原始量 | 归一化 |
//! |---|---|---|
//! | `coverage` | 地点内报道数 | 窗口内归一化（配置的 `normalization.kind`） |
//! | `sources` | 独立发布者数 | 窗口内归一化（同一类型） |
//! | `velocity` | 相对同粒度基线的 z-score | 用 `[fade_z, erupt_z]` 线性映射到 `[0,1]` |
//! | `recency` | 报道时刻的半衰期衰减均值 | 天然位于 `[0,1]` |
//! | `concentration` | Top1 关键词词频占比（无关键词时用来源集中度） | 天然位于 `[0,1]` |
//!
//! 融合分 `score = Σ weight_i × component_i`，再按同一归一化类型得到 `heat`。
//! `heat` 是窗口内展示量，不跨窗口比较；`raw_score` 是按 `doc_count` 落地的绝对强度，
//! 不参与任何窗口内归一化，因此可以跨窗口比较。
//!
//! 退化情形（只有一个地点或全部地点同分）在 `minmax` 下约定为 `1.0`（集合内全部并列
//! 最高），并被记入 `degenerate_components`，读取方不必猜测哪些分项没有分辨力。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_types::{
    AlgoVersion, Baseline, Breakdown, CellBaseline, ComponentKey, Error, HeatCell, HeatConfig,
    HeatEngine, HeatField, HeatInput, HotState, Normalization, PlaceBaseline, PlaceId, Provenance,
    ProvenanceInput, PublisherId, Result, SCHEMA_VERSION, StateBasis, StateThresholds, TimeQuality,
    TimeQualityDistribution, Trend, Window, quantize, sort_cells,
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
    let kind = config.normalization.kind;
    let min_history = config.min_history_windows_for(window.granularity);
    let half_life_seconds =
        window.duration().num_seconds() as f64 * f64::from(config.half_life_ratio);

    let places = accumulate(input, &window, half_life_seconds)?;
    let rows = finalize_rows(&input.baseline, places, &config.state, min_history);

    let coverage_norm = normalize(
        &rows
            .iter()
            .map(|row| f64::from(row.coverage))
            .collect::<Vec<_>>(),
        kind,
    );
    let sources_norm = normalize(
        &rows
            .iter()
            .map(|row| f64::from(row.sources))
            .collect::<Vec<_>>(),
        kind,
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
            // 绝对强度只按报道数落地：不引入未文档化的权重或窗口 min-max。
            raw_score: quantize(row.coverage as f32),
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
            baseline: row.baseline,
            degenerate_components: Vec::new(),
            top_keywords: row.top_keywords,
            state: HotState::Unknown,
            trend: Trend::Flat,
            doc_count: row.coverage,
            independent_sources: row.sources,
        });
    }

    for (cell, value) in cells.iter_mut().zip(normalize(&scores, kind)) {
        cell.heat = quantize(clamp01(value));
    }
    let degenerate = degenerate_components(&cells);
    for cell in &mut cells {
        cell.degenerate_components = degenerate.clone();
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
        let z = cell.breakdown.velocity_z;
        cell.state = state::classify(
            z,
            &cell.baseline,
            current_top.contains(&cell.place),
            previous_top.contains(&cell.place),
            &config.state,
        );
        cell.trend = state::trend(z);
    }

    let field = HeatField {
        schema: SCHEMA_VERSION,
        algo_version: AlgoVersion::current().to_string(),
        window: window.clone(),
        generated_at: input.window.end_utc.to_owned(),
        provenance: provenance(input, kind, min_history, config),
        cells,
        keywords: input.keywords.keywords.clone(),
    };
    field.validate()?;
    Ok(field)
}

/// 由输入文档与流水线计数组装 `provenance`；能在引擎内推导的计数不信任外部传入。
fn provenance(
    input: &HeatInput,
    kind: Normalization,
    min_history: u32,
    config: &HeatConfig,
) -> Provenance {
    let mut publishers: BTreeSet<PublisherId> = BTreeSet::new();
    let mut quality = TimeQualityDistribution::default();
    for doc in &input.docs {
        if let Some(publisher) = doc.doc.publisher_id() {
            publishers.insert(publisher);
        }
        match doc.doc.time_quality {
            TimeQuality::PreciselyPublished => quality.precisely_published += 1,
            TimeQuality::DayOnly => quality.day_only += 1,
            TimeQuality::BatchOnly => quality.batch_only += 1,
        }
    }
    let ProvenanceInput {
        unanchored_documents,
        deduplicated_documents,
        gdelt_batches_observed,
        gdelt_batches_expected,
    } = input.provenance;
    Provenance {
        input_documents: u32::try_from(input.docs.len()).unwrap_or(u32::MAX),
        publishers: u32::try_from(publishers.len()).unwrap_or(u32::MAX),
        unanchored_documents,
        deduplicated_documents,
        gdelt_batches_observed,
        gdelt_batches_expected,
        normalization: kind,
        time_quality: quality,
        baseline_windows: input.baseline.window_samples,
        min_history_windows: min_history,
        // `Sustained` 需要足够多的历史窗口；达不到时必须在结构里写明不可达。
        sustained_windows_reachable: input.baseline.window_samples
            >= config.state.sustained_windows,
    }
}

/// 单个地点的累加器；发布者已由规范化阶段确定，避免在统计期重复解析 URL。
struct PlaceAcc {
    name_en: String,
    name_zh: String,
    lat: f32,
    lon: f32,
    doc_count: u32,
    recency_sum: f64,
    recency_docs: u32,
    publishers: Vec<PublisherId>,
    keyword_tf_sum: u64,
    keyword_tf_max: u64,
    top_keywords: Vec<u32>,
}

/// 按地点聚合报道数、独立发布者、时间衰减与关键词。
fn accumulate(
    input: &HeatInput,
    window: &Window,
    half_life_seconds: f64,
) -> Result<BTreeMap<PlaceId, PlaceAcc>> {
    let mut places: BTreeMap<PlaceId, PlaceAcc> = BTreeMap::new();

    for doc in &input.docs {
        let publisher = doc.doc.publisher_id().ok_or_else(|| {
            Error::InvalidConfig(format!(
                "文档 {} 无法确定发布者：{}",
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
                    publishers: Vec::new(),
                    keyword_tf_sum: 0,
                    keyword_tf_max: 0,
                    top_keywords: Vec::new(),
                });
            acc.doc_count += 1;
            acc.publishers.push(publisher.clone());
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
    baseline: CellBaseline,
}

fn finalize_rows(
    baseline: &Baseline,
    places: BTreeMap<PlaceId, PlaceAcc>,
    thresholds: &StateThresholds,
    min_history: u32,
) -> Vec<RawRow> {
    places
        .into_iter()
        .map(|(place, mut acc)| {
            acc.publishers.sort_unstable();
            let (unique_sources, top_source_run) = unique_and_top_run(&acc.publishers);
            let sources = u16::try_from(unique_sources).unwrap_or(u16::MAX);
            let recency = if acc.recency_docs == 0 {
                0.0
            } else {
                (acc.recency_sum / f64::from(acc.recency_docs)) as f32
            };
            // 关键词可用时用 Top1 词频占比；否则退化为发布者集中度。
            let concentration_raw = if acc.keyword_tf_sum > 0 {
                (acc.keyword_tf_max as f64 / acc.keyword_tf_sum as f64) as f32
            } else {
                (top_source_run as f64 / f64::from(acc.doc_count)) as f32
            };
            let stats = baseline.stat(&place);
            let (velocity_z, evidence) =
                baseline_evidence(stats.as_ref(), acc.doc_count, thresholds, min_history);
            RawRow {
                velocity_z,
                baseline: evidence,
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

/// z-score 与证据等级。
///
/// `(coverage - mean) / std`；零方差且数值改变时饱和到配置的状态阈值，不再把稳定
/// 历史后的真实突增或消退误报成 `Flat`。饱和必须被记为 `z_saturated`，并且只在
/// 历史窗口数达到 `min_history` 时才允许支撑 `Erupting`/`Fading`。
fn baseline_evidence(
    baseline: Option<&PlaceBaseline>,
    coverage: u32,
    thresholds: &StateThresholds,
    min_history: u32,
) -> (f32, CellBaseline) {
    let Some(stats) = baseline else {
        return (0.0, CellBaseline::empty());
    };
    if stats.samples == 0 {
        return (0.0, CellBaseline::empty());
    }
    let windows = stats.samples;
    let zero_windows = stats.zero_windows.min(windows);
    let history_windows = windows.saturating_sub(zero_windows);
    let mean = round4_nonneg(stats.mean_coverage);
    let std = round4_nonneg(stats.std_coverage);
    let basis = if history_windows == 0 {
        StateBasis::NoHistory
    } else if windows < min_history {
        StateBasis::ThinHistory
    } else if std == 0.0 {
        StateBasis::EventOnly
    } else {
        StateBasis::Statistical
    };
    let delta = f64::from(coverage) - f64::from(stats.mean_coverage);
    let (velocity_z, z_saturated) = if std == 0.0 {
        if delta > 0.0 {
            (thresholds.erupt_z, true)
        } else if delta < 0.0 {
            (thresholds.fade_z, true)
        } else {
            (0.0, false)
        }
    } else {
        ((delta / f64::from(stats.std_coverage)) as f32, false)
    };
    (
        velocity_z,
        CellBaseline {
            windows,
            zero_windows,
            mean_coverage: mean,
            std_coverage: std,
            state_basis: basis,
            z_saturated,
        },
    )
}

fn round4_nonneg(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        pinfall_types::round4(value)
    } else {
        0.0
    }
}

/// 将 z-score 线性映射到 `[0,1]`：`fade_z → 0`、`erupt_z → 1`，中心不再强设为 0.5。
fn velocity_norm(z: f32, thresholds: &StateThresholds) -> f32 {
    let span = f64::from(thresholds.erupt_z) - f64::from(thresholds.fade_z);
    let normalized = (f64::from(z) - f64::from(thresholds.fade_z)) / span;
    normalized as f32
}

/// 窗口内归一化：`minmax` | `rank` | `log`。
///
/// 所有值相等（含单元素）时统一取 `1.0`，并由 `degenerate_components` 标注。
fn normalize(values: &[f64], kind: Normalization) -> Vec<f32> {
    match kind {
        Normalization::MinMax => min_max(values),
        Normalization::Rank => rank(values),
        Normalization::Log => min_max(
            &values
                .iter()
                .map(|value| (1.0 + value).ln())
                .collect::<Vec<_>>(),
        ),
    }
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

/// 窗口内平均秩归一化：并列取平均秩，结果位于 `[0,1]`。
fn rank(values: &[f64]) -> Vec<f32> {
    let count = values.len();
    if count <= 1 {
        return vec![1.0; count];
    }
    let mut order: Vec<usize> = (0..count).collect();
    // 值升序、同值按下标升序：完全确定，不依赖排序实现细节。
    order.sort_by(|left, right| {
        values[*left]
            .partial_cmp(&values[*right])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.cmp(right))
    });
    let mut ranks = vec![0.0_f64; count];
    let denominator = (count - 1) as f64;
    let mut start = 0usize;
    while start < count {
        let mut end = start + 1;
        while end < count && values[order[end]] == values[order[start]] {
            end += 1;
        }
        let average = ((start + end - 1) as f64) / 2.0;
        for slot in &order[start..end] {
            ranks[*slot] = average / denominator;
        }
        start = end;
    }
    ranks.into_iter().map(|value| value as f32).collect()
}

fn clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// 窗口内全同的分项；没有分辨力的分项必须被显式标注。
fn degenerate_components(cells: &[HeatCell]) -> Vec<ComponentKey> {
    let Some(first) = cells.first() else {
        return Vec::new();
    };
    [
        ComponentKey::Coverage,
        ComponentKey::Sources,
        ComponentKey::Velocity,
        ComponentKey::Recency,
        ComponentKey::Concentration,
    ]
    .into_iter()
    .filter(|key| {
        let reference = component_value(first, *key);
        cells
            .iter()
            .skip(1)
            .all(|cell| component_value(cell, *key) == reference)
    })
    .collect()
}

fn component_value(cell: &HeatCell, key: ComponentKey) -> f32 {
    match key {
        ComponentKey::Coverage => cell.breakdown.coverage,
        ComponentKey::Sources => cell.breakdown.sources,
        ComponentKey::Velocity => cell.breakdown.velocity,
        ComponentKey::Recency => cell.breakdown.recency,
        ComponentKey::Concentration => cell.breakdown.concentration,
    }
}

/// 已排序发布者列表中的去重数与最大同发布者连续段长度。
fn unique_and_top_run(publishers: &[PublisherId]) -> (usize, usize) {
    let mut unique = 0usize;
    let mut best = 0usize;
    let mut run = 0usize;
    let mut previous: Option<&PublisherId> = None;
    for publisher in publishers {
        if previous == Some(publisher) {
            run += 1;
        } else {
            unique += 1;
            run = 1;
            previous = Some(publisher);
        }
        best = best.max(run);
    }
    (unique, best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_and_top_run_counts_runs() {
        let publishers: Vec<PublisherId> = ["a.example", "a.example", "b.example", "c.example"]
            .into_iter()
            .map(|host| PublisherId::new(host).expect("合法域名"))
            .collect();
        assert_eq!(unique_and_top_run(&publishers), (3, 2));
        assert_eq!(unique_and_top_run(&[]), (0, 0));
    }

    #[test]
    fn min_max_degenerate_is_one() {
        assert_eq!(min_max(&[7.0]), vec![1.0]);
        assert_eq!(min_max(&[2.0, 2.0, 2.0]), vec![1.0, 1.0, 1.0]);
        assert_eq!(min_max(&[0.0, 5.0]), vec![0.0, 1.0]);
    }

    #[test]
    fn rank_and_log_are_bounded_and_deterministic() {
        let values = [1.0, 3.0, 3.0, 10.0];
        assert_eq!(rank(&values), vec![0.0, 0.5, 0.5, 1.0]);
        assert_eq!(rank(&[2.0]), vec![1.0]);
        let log = normalize(&values, Normalization::Log);
        assert_eq!(log.first().copied(), Some(0.0));
        assert_eq!(log.last().copied(), Some(1.0));
        assert_eq!(normalize(&values, Normalization::Log), log);
    }

    fn doc(url: &str, publisher: Option<&str>, place: PlaceId) -> pinfall_types::AnchoredDocument {
        let normalized = pinfall_types::NormalizedDocument {
            id: pinfall_types::DocId::from_url(url),
            source: pinfall_types::SourceId::new("test.feed").expect("合法来源"),
            publisher: publisher.map(|host| PublisherId::new(host).expect("合法域名")),
            canonical_url: url.to_owned(),
            title: format!("{url} report"),
            summary: None,
            published_at: None,
            time_quality: TimeQuality::PreciselyPublished,
            fetched_at: chrono::Utc::now(),
            lang: pinfall_types::Lang::En,
            geo_hints: Vec::new(),
        };
        pinfall_types::AnchoredDocument {
            doc: normalized,
            places: vec![pinfall_types::PlaceMention {
                place,
                name_en: "Tokyo".to_owned(),
                name_zh: "东京".to_owned(),
                lat: 35.6895,
                lon: 139.6917,
                confidence: 0.9,
                method: pinfall_types::AnchorMethod::ExactAlias,
                rolled_up: false,
                country_conflict: false,
            }],
        }
    }

    fn place() -> PlaceId {
        PlaceId::Country(pinfall_types::CountryCode::new("JP").expect("合法"))
    }

    fn day_window() -> Window {
        let end = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻");
        Window::ending_at(end, pinfall_types::Granularity::Day).expect("合法窗口")
    }

    fn input_with(docs: Vec<pinfall_types::AnchoredDocument>, baseline: Baseline) -> HeatInput {
        let window = day_window();
        HeatInput {
            window: window.clone(),
            docs,
            keywords: pinfall_types::KeywordSet::empty(window),
            baseline,
            provenance: ProvenanceInput::default(),
        }
    }

    #[test]
    fn independent_sources_count_publishers_not_hosts() {
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let input = input_with(
            vec![
                doc("https://news.example.com/a", Some("example.com"), place()),
                doc("https://www.example.com/b", Some("example.com"), place()),
            ],
            Baseline::default(),
        );
        let field = compute(&input, &config).expect("计算成功");
        let cell = field.cell(&place()).expect("地点存在");
        assert_eq!(cell.breakdown.sources_raw, 1);
        assert_eq!(cell.independent_sources, 1);
    }

    #[test]
    fn missing_publisher_falls_back_to_host_for_independent_sources() {
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let input = input_with(
            vec![
                doc("https://www.fallback.example/a", None, place()),
                doc("https://fallback.example/b", None, place()),
            ],
            Baseline::default(),
        );
        let field = compute(&input, &config).expect("计算成功");
        assert_eq!(
            field.cell(&place()).expect("地点存在").independent_sources,
            1
        );
    }

    #[test]
    fn baseline_evidence_handles_missing_and_zero_std() {
        let thresholds = HeatConfig::load_embedded().expect("内嵌配置合法").state;
        let (z, evidence) = baseline_evidence(None, 5, &thresholds, 14);
        assert_eq!(z, 0.0);
        assert_eq!(evidence.state_basis, StateBasis::NoBaseline);

        let flat = PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 0.0,
            samples: 28,
            zero_windows: 0,
        };
        let (z, evidence) = baseline_evidence(Some(&flat), 50, &thresholds, 14);
        assert_eq!(z, thresholds.erupt_z);
        assert!(evidence.z_saturated);
        assert_eq!(evidence.state_basis, StateBasis::EventOnly);
        assert_eq!(
            baseline_evidence(Some(&flat), 0, &thresholds, 14).0,
            thresholds.fade_z
        );
        let (z, evidence) = baseline_evidence(Some(&flat), 10, &thresholds, 14);
        assert_eq!(z, 0.0);
        assert!(!evidence.z_saturated);

        let stats = PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 2.0,
            samples: 28,
            zero_windows: 0,
        };
        let (z, evidence) = baseline_evidence(Some(&stats), 14, &thresholds, 14);
        assert_eq!(z, 2.0);
        assert_eq!(evidence.state_basis, StateBasis::Statistical);
        assert!(!evidence.z_saturated);
    }

    #[test]
    fn thin_history_is_not_statistical() {
        let thresholds = HeatConfig::load_embedded().expect("内嵌配置合法").state;
        let stats = PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 2.0,
            samples: 3,
            zero_windows: 0,
        };
        let (_, evidence) = baseline_evidence(Some(&stats), 40, &thresholds, 14);
        assert_eq!(evidence.state_basis, StateBasis::ThinHistory);
    }

    #[test]
    fn raw_score_tracks_doc_count_and_heat_stays_in_window() {
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let input = input_with(
            vec![
                doc("https://a.example/1", Some("a.example"), place()),
                doc("https://b.example/1", Some("b.example"), place()),
            ],
            Baseline::default(),
        );
        let field = compute(&input, &config).expect("计算成功");
        let cell = field.cell(&place()).expect("地点存在");
        assert_eq!(cell.raw_score, 2.0);
        assert_eq!(cell.heat, 1.0);
        assert!(cell.degenerate_components.contains(&ComponentKey::Coverage));
    }

    #[test]
    fn provenance_reports_quality_publishers_and_evidence() {
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let mut input = input_with(
            vec![doc("https://a.example/1", Some("a.example"), place())],
            Baseline::default(),
        );
        input.docs[0].doc.time_quality = TimeQuality::BatchOnly;
        input.provenance = ProvenanceInput {
            unanchored_documents: 0,
            deduplicated_documents: 3,
            gdelt_batches_observed: 90,
            gdelt_batches_expected: Some(96),
        };
        let field = compute(&input, &config).expect("计算成功");
        let provenance = &field.provenance;
        assert_eq!(provenance.input_documents, 1);
        assert_eq!(provenance.publishers, 1);
        assert_eq!(provenance.deduplicated_documents, 3);
        assert_eq!(provenance.time_quality.batch_only, 1);
        assert_eq!(provenance.normalization, Normalization::MinMax);
        assert_eq!(provenance.baseline_windows, 0);
        assert_eq!(
            provenance.min_history_windows,
            config.min_history_windows_for(pinfall_types::Granularity::Day)
        );
        assert!(!provenance.sustained_windows_reachable);
    }
}
