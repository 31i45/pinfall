//! 热度场：流水线的唯一标准输出，渲染层只读它，不在 UI 内做统计。

use std::cmp::Ordering;
use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::algo::AlgoVersion;
use crate::canonical::{is_quantized, round4};
use crate::error::{Error, Result};
use crate::ids::PlaceId;
use crate::item::AnchoredDocument;
use crate::keyword::KeywordSet;
use crate::time::Window;

/// 当前 HeatField 结构版本。
///
/// v3 相对 v2 的变化：新增 `provenance`（输入证据）、`HeatCell.baseline`（逐地点
/// 基线证据与 `state_basis`）、`HeatCell.raw_score`（跨窗口可比的绝对强度）与
/// `HeatCell.degenerate_components`（窗口内全同的分项），并新增 `HotState::New`。
/// v2 及更早的快照必须被显式拒绝（`Error::UnsupportedSchema`），不得按 v3 解释。
pub const SCHEMA_VERSION: u16 = 3;

/// 热点状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotState {
    /// 基线不足：没有足够历史证据判定热点状态。
    Unknown,
    /// 首次出现：该地点在全部历史窗口中缺席，当窗进入 top-k。
    New,
    /// 新爆发：相对已有基线突增显著，且基线证据达到统计口径。
    Erupting,
    /// 持续：与基线持平且已持续多个窗口。
    Sustained,
    /// 升温：明显高于基线但未达爆发阈值。
    Heating,
    /// 降温：明显低于基线但未达消退阈值。
    Cooling,
    /// 消退：远低于基线。
    Fading,
    /// 迁移：上一窗口的热点地点掉出前列，新地点进入。
    Migrated,
}

/// 逐地点基线证据等级：把「证据不足」写进结构，而不是用阈值冒充统计显著。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateBasis {
    /// 没有任何可用历史窗口（`baseline.window_samples == 0`）。
    NoBaseline,
    /// 有历史窗口，但该地点在全部历史窗口中缺席。
    NoHistory,
    /// 历史窗口数不足 `min_history_windows`。
    ThinHistory,
    /// 历史窗口数充足且覆盖量方差非零，z-score 可作比较依据。
    Statistical,
    /// 历史窗口数充足但覆盖量方差为零：只有事件本身可依据，z 由饱和规则给出。
    EventOnly,
}

/// 窗口内归一化方式；快照必须记录实际使用的类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Normalization {
    /// 窗口内 min-max。
    #[default]
    #[serde(rename = "minmax")]
    MinMax,
    /// 窗口内平均秩（并列取平均秩）。
    Rank,
    /// `ln(1 + v)` 后再做窗口内 min-max。
    Log,
}

/// 分项键名，用于标记窗口内全同的分项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKey {
    /// 报道数分项。
    Coverage,
    /// 独立来源数分项。
    Sources,
    /// 增速分项。
    Velocity,
    /// 时间衰减分项。
    Recency,
    /// 集中度分项。
    Concentration,
}

/// 时间质量分布：窗口内文档按 `TimeQuality` 计数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeQualityDistribution {
    /// 有精确发布时刻的文档数。
    pub precisely_published: u32,
    /// 只有发布日期的文档数。
    pub day_only: u32,
    /// 只有采集批次时间的文档数。
    pub batch_only: u32,
}

impl TimeQualityDistribution {
    /// 三类计数之和。
    pub fn total(&self) -> u32 {
        self.precisely_published
            .saturating_add(self.day_only)
            .saturating_add(self.batch_only)
    }
}

/// 输入证据：说明这个窗口的结果建立在多少数据上。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    /// 进入热度计算的窗口内文档数（合并、去重后）。
    pub input_documents: u32,
    /// 这些文档覆盖的独立发布者数。
    pub publishers: u32,
    /// 窗口内未锚定到任何地点、因此不产生热度单元的文档数。
    pub unanchored_documents: u32,
    /// 规范化阶段因 `DocId`/同发布者标题重复而丢弃的文档数。
    pub deduplicated_documents: u32,
    /// 窗口内已观察到的 GDELT 批次数。
    pub gdelt_batches_observed: u32,
    /// 窗口内应有的 GDELT 批次数；`None` 表示不可判定。
    pub gdelt_batches_expected: Option<u32>,
    /// 实际使用的归一化方式。
    pub normalization: Normalization,
    /// 时间质量分布。
    pub time_quality: TimeQualityDistribution,
    /// 实际参与基线的历史窗口数。
    pub baseline_windows: u32,
    /// 判定统计显著所需的最小历史窗口数。
    pub min_history_windows: u32,
    /// 当前基线窗口数是否足以达到 `sustained_windows`；false 表示 `Sustained` 不可达。
    pub sustained_windows_reachable: bool,
}

/// 流水线交给热度引擎的、无法从文档自身推导的输入计数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceInput {
    /// 未被锚定到任何地点的窗口内文档数。
    #[serde(default)]
    pub unanchored_documents: u32,
    /// 规范化阶段丢弃的重复文档数。
    #[serde(default)]
    pub deduplicated_documents: u32,
    /// 已观察到的 GDELT 批次数。
    #[serde(default)]
    pub gdelt_batches_observed: u32,
    /// 应有的 GDELT 批次数；`None` 表示不可判定。
    #[serde(default)]
    pub gdelt_batches_expected: Option<u32>,
}

/// 趋势方向，用于浮现与检查器文案。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trend {
    /// 上升。
    Up,
    /// 平稳。
    Flat,
    /// 下降。
    Down,
}

/// 热度分项：每项归一化到 0..=1，同时保留原始量以便解释。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Breakdown {
    /// 报道数分项。
    #[serde(with = "crate::serde_f32_4dp")]
    pub coverage: f32,
    /// 独立来源数分项。
    #[serde(with = "crate::serde_f32_4dp")]
    pub sources: f32,
    /// 相对基线的增速分项。
    #[serde(with = "crate::serde_f32_4dp")]
    pub velocity: f32,
    /// 时间衰减分项。
    #[serde(with = "crate::serde_f32_4dp")]
    pub recency: f32,
    /// 地点内集中度分项。
    #[serde(with = "crate::serde_f32_4dp")]
    pub concentration: f32,
    /// 原始报道数。
    pub coverage_raw: u32,
    /// 原始独立来源数。
    pub sources_raw: u16,
    /// 原始 z-score（可正可负）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub velocity_z: f32,
    /// 原始集中度（Top1 关键词或来源占比）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub concentration_raw: f32,
}

/// 单个地点的基线证据快照。
///
/// 这里记录的是**产生本单元时的证据**，读取方不必再回查历史窗口即可判断
/// 「这个状态是统计得出的还是证据不足」。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CellBaseline {
    /// 参与基线的历史窗口数。
    pub windows: u32,
    /// 其中该地点缺席（覆盖量为 0）的窗口数。
    pub zero_windows: u32,
    /// 覆盖量均值。
    #[serde(with = "crate::serde_f32_4dp")]
    pub mean_coverage: f32,
    /// 覆盖量标准差。
    #[serde(with = "crate::serde_f32_4dp")]
    pub std_coverage: f32,
    /// 证据等级。
    pub state_basis: StateBasis,
    /// `velocity_z` 是否由零方差饱和规则给出，而非由标准差直接算出。
    pub z_saturated: bool,
}

impl CellBaseline {
    /// 该地点在基线窗口中出现过的窗口数。
    pub fn history_windows(&self) -> u32 {
        self.windows.saturating_sub(self.zero_windows)
    }

    /// 没有任何基线证据的零值。
    pub const fn empty() -> Self {
        Self {
            windows: 0,
            zero_windows: 0,
            mean_coverage: 0.0,
            std_coverage: 0.0,
            state_basis: StateBasis::NoBaseline,
            z_saturated: false,
        }
    }
}

impl Default for CellBaseline {
    fn default() -> Self {
        Self::empty()
    }
}

/// 单个地点的热度单元。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatCell {
    /// 地点标识。
    pub place: PlaceId,
    /// 英文名。
    pub name_en: String,
    /// 中文名。
    pub name_zh: String,
    /// 纬度。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lat: f32,
    /// 经度。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lon: f32,
    /// 归一化热度，0..=1；窗口内展示量，不跨窗口比较。
    #[serde(with = "crate::serde_f32_4dp")]
    pub heat: f32,
    /// 绝对强度：按 `doc_count` 落地的原始量，跨窗口可比，不参与窗口内归一化。
    #[serde(default, with = "crate::serde_f32_4dp")]
    pub raw_score: f32,
    /// 分项明细。
    pub breakdown: Breakdown,
    /// 基线证据。
    #[serde(default)]
    pub baseline: CellBaseline,
    /// 窗口内全同（无法区分地点）的分项，按 [`ComponentKey`] 升序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub degenerate_components: Vec<ComponentKey>,
    /// Top 关键词在 `HeatField::keywords` 中的下标。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_keywords: Vec<u32>,
    /// 热点状态。
    pub state: HotState,
    /// 趋势。
    pub trend: Trend,
    /// 窗口内报道数。
    pub doc_count: u32,
    /// 独立来源数。
    pub independent_sources: u16,
}

/// 某地点在过去基线窗口内的统计。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaceBaseline {
    /// 覆盖量均值。
    #[serde(with = "crate::serde_f32_4dp")]
    pub mean_coverage: f32,
    /// 覆盖量标准差。
    #[serde(with = "crate::serde_f32_4dp")]
    pub std_coverage: f32,
    /// 参与统计的窗口数。
    pub samples: u32,
    /// 其中覆盖量为 0 的窗口数。
    #[serde(default)]
    pub zero_windows: u32,
}

impl PlaceBaseline {
    /// 全部历史窗口中该地点都缺席。
    pub fn never_seen(&self) -> bool {
        self.samples > 0 && self.zero_windows >= self.samples
    }
}

/// 基线数据：地点列表按稳定序排列，保证确定性。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    /// 配置要求的基线窗口数。
    #[serde(default)]
    pub requested_windows: u32,
    /// 从上一窗口向前连续存在的窗口数；地点在其中缺席表示覆盖量为 0。
    #[serde(default)]
    pub window_samples: u32,
    /// 上一窗口按热度降序排列的地点；只取配置要求的前 k 项。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_ranking: Vec<PlaceId>,
    /// 每个地点的历史统计；在历史中从未出现的地点按全零序列处理。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_place: Vec<(PlaceId, PlaceBaseline)>,
}

impl Baseline {
    /// 查询已出现地点的基线统计。
    pub fn get(&self, place: &PlaceId) -> Option<&PlaceBaseline> {
        self.per_place
            .iter()
            .find_map(|(key, stats)| (key == place).then_some(stats))
    }

    /// 查询地点统计；已知连续历史中从未出现的地点返回全零基线。
    pub fn stat(&self, place: &PlaceId) -> Option<PlaceBaseline> {
        self.get(place).copied().or_else(|| {
            (self.window_samples > 0).then_some(PlaceBaseline {
                mean_coverage: 0.0,
                std_coverage: 0.0,
                samples: self.window_samples,
                zero_windows: self.window_samples,
            })
        })
    }
}

/// 热度引擎的输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatInput {
    /// 统计窗口。
    pub window: Window,
    /// 已锚定文档。
    pub docs: Vec<AnchoredDocument>,
    /// 同窗口关键词结果。
    pub keywords: KeywordSet,
    /// 历史基线。
    pub baseline: Baseline,
    /// 无法从文档自身推导的输入计数。
    #[serde(default)]
    pub provenance: ProvenanceInput,
}

/// 一个窗口的完整热度场。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatField {
    /// 结构版本，固定为 [`SCHEMA_VERSION`]。
    pub schema: u16,
    /// 生成本数据的算法版本组合，例如 `heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0`。
    pub algo_version: String,
    /// 统计窗口。
    pub window: Window,
    /// 生成时刻（UTC）。
    pub generated_at: DateTime<Utc>,
    /// 输入证据。
    #[serde(default)]
    pub provenance: Provenance,
    /// 地点热度，按 [`cmp_cells`] 排序。
    pub cells: Vec<HeatCell>,
    /// 关键词，按 [`cmp_keywords`] 排序。
    #[serde(default)]
    pub keywords: Vec<crate::keyword::KeywordSummary>,
}

impl HeatField {
    /// 本实现支持的结构版本。
    pub const SCHEMA: u16 = SCHEMA_VERSION;

    /// 合法空场：窗口内没有任何信号。
    pub fn empty(
        window: Window,
        algo_version: impl Into<String>,
        generated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            algo_version: algo_version.into(),
            window,
            generated_at,
            provenance: Provenance::default(),
            cells: Vec::new(),
            keywords: Vec::new(),
        }
    }

    /// 查询单个地点。
    pub fn cell(&self, place: &PlaceId) -> Option<&HeatCell> {
        self.cells.iter().find(|cell| &cell.place == place)
    }

    /// 按热度排序后的前 `limit` 个地点。
    pub fn top_cells(&self, limit: usize) -> &[HeatCell] {
        &self.cells[..self.cells.len().min(limit)]
    }

    /// 全量校验：版本、窗口、数值范围与量化、证据自洽、索引与排序。
    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema {
                found: self.schema,
                supported: SCHEMA_VERSION,
            });
        }
        Window::new(
            self.window.start_utc,
            self.window.end_utc,
            self.window.granularity,
        )?;
        AlgoVersion::parse(&self.algo_version)?;
        check_provenance(&self.provenance, &self.cells)?;

        let mut previous: Option<&HeatCell> = None;
        let mut seen_places = BTreeSet::new();
        for cell in &self.cells {
            if !seen_places.insert(&cell.place) {
                return Err(Error::NotCanonical("HeatField::cells 含重复 PlaceId"));
            }
            check_unit("heat", cell.heat)?;
            check_range("raw_score", cell.raw_score, 0.0, f32::MAX)?;
            check_range("lat", cell.lat, -90.0, 90.0)?;
            check_range("lon", cell.lon, -180.0, 180.0)?;
            if cell.name_en.is_empty() {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 缺少英文名",
                    cell.place.display_token()
                )));
            }
            if cell.doc_count == 0 {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 的 doc_count 必须为正",
                    cell.place.display_token()
                )));
            }
            if cell.raw_score <= 0.0 {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 的 raw_score 必须为正",
                    cell.place.display_token()
                )));
            }
            check_unit("breakdown.coverage", cell.breakdown.coverage)?;
            check_unit("breakdown.sources", cell.breakdown.sources)?;
            check_unit("breakdown.velocity", cell.breakdown.velocity)?;
            check_unit("breakdown.recency", cell.breakdown.recency)?;
            check_unit("breakdown.concentration", cell.breakdown.concentration)?;
            check_range(
                "breakdown.concentration_raw",
                cell.breakdown.concentration_raw,
                0.0,
                f32::MAX,
            )?;
            if !cell.breakdown.velocity_z.is_finite() {
                return Err(Error::NonFinite {
                    field: "breakdown.velocity_z",
                });
            }
            if !is_quantized(cell.breakdown.velocity_z) {
                return Err(Error::NotQuantized(format!(
                    "breakdown.velocity_z = {}",
                    cell.breakdown.velocity_z
                )));
            }
            check_cell_baseline(
                &cell.baseline,
                cell.breakdown.velocity_z,
                self.provenance.min_history_windows,
            )?;
            if cell.state == HotState::Erupting
                && !matches!(
                    cell.baseline.state_basis,
                    StateBasis::Statistical | StateBasis::EventOnly
                )
            {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 的 Erupting 状态缺少统计证据：{:?}",
                    cell.place.display_token(),
                    cell.baseline.state_basis
                )));
            }
            if cell.state == HotState::New && cell.baseline.history_windows() > 0 {
                return Err(Error::InvalidConfig(format!(
                    "地点 {} 的 New 状态与历史窗口矛盾",
                    cell.place.display_token()
                )));
            }
            let mut previous_component: Option<ComponentKey> = None;
            for component in &cell.degenerate_components {
                if let Some(earlier) = previous_component
                    && earlier >= *component
                {
                    return Err(Error::NotCanonical(
                        "HeatCell::degenerate_components 未按 ComponentKey 严格升序",
                    ));
                }
                previous_component = Some(*component);
            }
            let mut seen_keywords = BTreeSet::new();
            for index in &cell.top_keywords {
                if usize::try_from(*index).map_or(true, |slot| slot >= self.keywords.len()) {
                    return Err(Error::IndexOutOfRange("HeatCell::top_keywords"));
                }
                if !seen_keywords.insert(*index) {
                    return Err(Error::NotCanonical("HeatCell::top_keywords 含重复下标"));
                }
            }
            if let Some(earlier) = previous
                && cmp_cells(earlier, cell) == Ordering::Greater
            {
                return Err(Error::NotCanonical("HeatField::cells"));
            }
            previous = Some(cell);
        }

        let mut previous: Option<&crate::keyword::KeywordSummary> = None;
        for keyword in &self.keywords {
            if keyword.term.is_empty() {
                return Err(Error::InvalidConfig("关键词不能为空串".to_owned()));
            }
            if keyword.df == 0 || keyword.tf < keyword.df {
                return Err(Error::InvalidConfig(format!(
                    "关键词 {} 的 tf/df 不自洽",
                    keyword.term
                )));
            }
            check_range("tf_idf", keyword.tf_idf, 0.0, f32::MAX)?;
            check_range("burst", keyword.burst, 0.0, f32::MAX)?;
            let mut previous_place: Option<&PlaceId> = None;
            for place in &keyword.places {
                if let Some(earlier) = previous_place {
                    match earlier.cmp(place) {
                        Ordering::Greater => {
                            return Err(Error::NotCanonical(
                                "KeywordSummary::places 未按 PlaceId 升序",
                            ));
                        }
                        Ordering::Equal => {
                            return Err(Error::NotCanonical(
                                "KeywordSummary::places 含重复 PlaceId",
                            ));
                        }
                        Ordering::Less => {}
                    }
                }
                previous_place = Some(place);
            }
            if let Some(earlier) = previous
                && cmp_keywords(earlier, keyword) == Ordering::Greater
            {
                return Err(Error::NotCanonical("HeatField::keywords"));
            }
            previous = Some(keyword);
        }

        Ok(())
    }
}

/// `provenance` 的自洽校验：计数不得互相矛盾，缺省值不得冒充真实证据。
fn check_provenance(provenance: &Provenance, cells: &[HeatCell]) -> Result<()> {
    if provenance.unanchored_documents > provenance.input_documents {
        return Err(Error::InvalidConfig(
            "provenance.unanchored_documents 不得超过 input_documents".to_owned(),
        ));
    }
    if provenance.publishers > provenance.input_documents {
        return Err(Error::InvalidConfig(
            "provenance.publishers 不得超过 input_documents".to_owned(),
        ));
    }
    if let Some(expected) = provenance.gdelt_batches_expected
        && provenance.gdelt_batches_observed > expected
    {
        return Err(Error::InvalidConfig(
            "provenance.gdelt_batches_observed 不得超过应有批次数".to_owned(),
        ));
    }
    if provenance.time_quality.total() != provenance.input_documents {
        return Err(Error::InvalidConfig(format!(
            "provenance.time_quality 之和 {} 与 input_documents {} 不一致",
            provenance.time_quality.total(),
            provenance.input_documents
        )));
    }
    if !cells.is_empty() {
        if provenance.input_documents == 0 {
            return Err(Error::InvalidConfig(
                "provenance.input_documents 在非空热度场中必须为正".to_owned(),
            ));
        }
        if provenance.publishers == 0 {
            return Err(Error::InvalidConfig(
                "provenance.publishers 在非空热度场中必须为正".to_owned(),
            ));
        }
        if provenance.min_history_windows == 0 {
            return Err(Error::InvalidConfig(
                "provenance.min_history_windows 缺失：v3 必须写明统计显著所需窗口数".to_owned(),
            ));
        }
    }
    Ok(())
}

/// 逐地点基线证据的自洽校验。
///
/// `min_history_windows` 来自 `provenance`：`Statistical`/`EventOnly` 必须达到该下限，
/// `ThinHistory` 必须低于它。这样伪造的 `state_basis` 无法通过 `validate`。
fn check_cell_baseline(
    baseline: &CellBaseline,
    velocity_z: f32,
    min_history_windows: u32,
) -> Result<()> {
    check_range(
        "baseline.mean_coverage",
        baseline.mean_coverage,
        0.0,
        f32::MAX,
    )?;
    check_range(
        "baseline.std_coverage",
        baseline.std_coverage,
        0.0,
        f32::MAX,
    )?;
    if baseline.zero_windows > baseline.windows {
        return Err(Error::InvalidConfig(
            "baseline.zero_windows 不得超过 windows".to_owned(),
        ));
    }
    let consistent = match baseline.state_basis {
        StateBasis::NoBaseline => baseline.windows == 0 && baseline.zero_windows == 0,
        StateBasis::NoHistory => baseline.windows > 0 && baseline.zero_windows == baseline.windows,
        StateBasis::ThinHistory => {
            baseline.windows > 0
                && baseline.zero_windows < baseline.windows
                && baseline.windows < min_history_windows
        }
        StateBasis::Statistical => {
            baseline.windows >= min_history_windows
                && baseline.zero_windows < baseline.windows
                && baseline.std_coverage > 0.0
        }
        StateBasis::EventOnly => {
            baseline.windows >= min_history_windows
                && baseline.zero_windows < baseline.windows
                && baseline.std_coverage == 0.0
        }
    };
    if !consistent {
        return Err(Error::InvalidConfig(format!(
            "baseline.state_basis={:?} 与 windows={} zero_windows={} std={} min_history={} 矛盾",
            baseline.state_basis,
            baseline.windows,
            baseline.zero_windows,
            baseline.std_coverage,
            min_history_windows
        )));
    }
    if baseline.std_coverage > 0.0 && baseline.z_saturated {
        return Err(Error::InvalidConfig(
            "baseline.z_saturated 只允许出现在零方差历史".to_owned(),
        ));
    }
    if baseline.std_coverage == 0.0 && baseline.z_saturated != (velocity_z != 0.0) {
        return Err(Error::InvalidConfig(
            "baseline.z_saturated 与零方差下的 velocity_z 不一致".to_owned(),
        ));
    }
    Ok(())
}

impl PlaceId {
    /// 稳定、可读的调试标记：`country:JP` / `city:1850147`。
    pub fn display_token(&self) -> String {
        match self {
            Self::Country(code) => format!("country:{}", code.as_str()),
            Self::City(id) => format!("city:{}", id.get()),
        }
    }
}

fn check_unit(field: &'static str, value: f32) -> Result<()> {
    check_range(field, value, 0.0, 1.0)
}

fn check_range(field: &'static str, value: f32, min: f32, max: f32) -> Result<()> {
    if !value.is_finite() {
        return Err(Error::NonFinite { field });
    }
    if value < min || value > max {
        return Err(Error::OutOfRange {
            field,
            value,
            min,
            max,
        });
    }
    if !is_quantized(value) {
        return Err(Error::NotQuantized(format!("{field} = {value}")));
    }
    Ok(())
}

/// 地点排序：热度降序，同热度按地点稳定序。
pub fn cmp_cells(a: &HeatCell, b: &HeatCell) -> Ordering {
    b.heat
        .partial_cmp(&a.heat)
        .unwrap_or(Ordering::Equal)
        .then_with(|| a.place.cmp(&b.place))
}

/// 关键词排序：TF-IDF 降序、突增降序、词项字典序。
pub fn cmp_keywords(
    a: &crate::keyword::KeywordSummary,
    b: &crate::keyword::KeywordSummary,
) -> Ordering {
    b.tf_idf
        .partial_cmp(&a.tf_idf)
        .unwrap_or(Ordering::Equal)
        .then_with(|| b.burst.partial_cmp(&a.burst).unwrap_or(Ordering::Equal))
        .then_with(|| a.term.cmp(&b.term))
}

/// 按规范排序地点。
pub fn sort_cells(cells: &mut [HeatCell]) {
    cells.sort_by(cmp_cells);
}

/// 按规范排序关键词。
pub fn sort_keywords(keywords: &mut [crate::keyword::KeywordSummary]) {
    keywords.sort_by(cmp_keywords);
}

/// 量化到 4 位小数，供引擎在写入 HeatField 前统一调用。
pub fn quantize(value: f32) -> f32 {
    round4(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{CityId, CountryCode};

    const ALGO: &str = "heat-0.4.0+geo-0.3.0+kw-0.2.0+src-0.1.0";

    fn window() -> Window {
        use chrono::TimeZone;

        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻合法");
        Window::ending_at(end, crate::time::Granularity::Day).expect("合法窗口")
    }

    fn breakdown() -> Breakdown {
        Breakdown {
            coverage: 0.5,
            sources: 0.4,
            velocity: 0.3,
            recency: 0.9,
            concentration: 0.2,
            coverage_raw: 12,
            sources_raw: 5,
            velocity_z: 2.5,
            concentration_raw: 0.35,
        }
    }

    fn cell_baseline() -> CellBaseline {
        CellBaseline {
            windows: 28,
            zero_windows: 0,
            mean_coverage: 5.0,
            std_coverage: 2.0,
            state_basis: StateBasis::Statistical,
            z_saturated: false,
        }
    }

    fn provenance() -> Provenance {
        Provenance {
            input_documents: 12,
            publishers: 3,
            unanchored_documents: 0,
            deduplicated_documents: 0,
            gdelt_batches_observed: 0,
            gdelt_batches_expected: None,
            normalization: Normalization::MinMax,
            time_quality: TimeQualityDistribution {
                precisely_published: 12,
                day_only: 0,
                batch_only: 0,
            },
            baseline_windows: 28,
            min_history_windows: 14,
            sustained_windows_reachable: true,
        }
    }

    fn cell(place: PlaceId, name: &str, heat: f32) -> HeatCell {
        HeatCell {
            place,
            name_en: name.to_owned(),
            name_zh: name.to_owned(),
            lat: 0.0,
            lon: 0.0,
            heat,
            raw_score: 12.0,
            breakdown: breakdown(),
            baseline: cell_baseline(),
            degenerate_components: Vec::new(),
            top_keywords: Vec::new(),
            state: HotState::Heating,
            trend: Trend::Up,
            doc_count: 12,
            independent_sources: 5,
        }
    }

    fn field_with(cells: Vec<HeatCell>) -> HeatField {
        let mut field = HeatField::empty(window(), ALGO, Utc::now());
        field.provenance = provenance();
        field.cells = cells;
        field
    }

    #[test]
    fn empty_field_is_valid() {
        let field = HeatField::empty(window(), ALGO, Utc::now());
        field.validate().expect("空场必须合法");
    }

    #[test]
    fn schema_v2_is_rejected() {
        let mut field = field_with(Vec::new());
        field.schema = 2;
        assert!(matches!(
            field.validate(),
            Err(Error::UnsupportedSchema {
                found: 2,
                supported: 3
            })
        ));
    }

    #[test]
    fn sorting_ignores_raw_score() {
        let japan = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let us = PlaceId::Country(CountryCode::new("US").expect("合法"));
        let mut heavy = cell(japan.clone(), "Japan", 0.5);
        heavy.raw_score = 900.0;
        let mut light = cell(us.clone(), "US", 0.5);
        light.raw_score = 1.0;
        let mut cells = vec![heavy, light];
        sort_cells(&mut cells);
        assert_eq!(cells[0].place, japan, "同热度时仍按 PlaceId 稳定序");
        assert_eq!(cells[1].place, us, "raw_score 不参与排序");
    }

    #[test]
    fn sorting_is_total_and_stable() {
        let tokyo = PlaceId::City(CityId::new(1850147).expect("合法"));
        let japan = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut cells = vec![
            cell(japan.clone(), "Japan", 0.4),
            cell(tokyo.clone(), "Tokyo", 0.9),
            cell(
                PlaceId::Country(CountryCode::new("US").expect("合法")),
                "US",
                0.4,
            ),
        ];
        sort_cells(&mut cells);
        assert_eq!(cells.first().map(|c| c.heat), Some(0.9));
        assert_eq!(cells.get(1).map(|c| c.place.clone()), Some(japan));
        assert_eq!(cells.get(2).map(|c| c.heat), Some(0.4));
        field_with(cells).validate().expect("排序后必须合法");
    }

    #[test]
    fn validate_rejects_unquantized_and_out_of_range() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = field_with(vec![cell(place.clone(), "Japan", 0.123_456_78)]);
        assert!(matches!(field.validate(), Err(Error::NotQuantized(_))));
        field.cells = vec![cell(place, "Japan", 1.5)];
        assert!(matches!(field.validate(), Err(Error::OutOfRange { .. })));
    }

    #[test]
    fn validate_rejects_unquantized_raw_score() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.raw_score = 12.123_456;
        let field = field_with(vec![item]);
        assert!(matches!(field.validate(), Err(Error::NotQuantized(_))));
    }

    #[test]
    fn validate_rejects_negative_or_missing_baseline() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place.clone(), "Japan", 0.5);
        item.baseline.mean_coverage = -1.0;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::OutOfRange { .. })
        ));

        let mut item = cell(place, "Japan", 0.5);
        item.baseline = CellBaseline::empty();
        let error = field_with(vec![item])
            .validate()
            .expect_err("无证据的单元必须自洽");
        // NoBaseline 与 windows=0 自洽；但 z 与零方差饱和规则不一致时仍要失败。
        assert!(error.to_string().contains("z_saturated"), "{error}");
    }

    #[test]
    fn validate_rejects_basis_contradictions() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.baseline.state_basis = StateBasis::NoBaseline;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::InvalidConfig(_))
        ));

        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.baseline.state_basis = StateBasis::NoHistory;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::InvalidConfig(_))
        ));

        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.baseline.state_basis = StateBasis::Statistical;
        item.baseline.std_coverage = 0.0;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::InvalidConfig(_))
        ));
    }

    #[test]
    fn validate_rejects_inconsistent_z_saturation() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place.clone(), "Japan", 0.5);
        item.baseline.z_saturated = true;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::InvalidConfig(_))
        ));

        let mut item = cell(place, "Japan", 0.5);
        item.baseline.std_coverage = 0.0;
        item.baseline.state_basis = StateBasis::EventOnly;
        item.baseline.z_saturated = false;
        item.breakdown.velocity_z = 3.0;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::InvalidConfig(_))
        ));
    }

    #[test]
    fn validate_rejects_missing_or_inconsistent_provenance() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = field_with(vec![cell(place, "Japan", 0.5)]);
        field.provenance = Provenance::default();
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));

        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = field_with(vec![cell(place, "Japan", 0.5)]);
        field.provenance.time_quality.day_only = 1;
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn validate_rejects_forged_state_basis_against_min_history() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place.clone(), "Japan", 0.5);
        item.baseline.windows = 5;
        item.baseline.zero_windows = 0;
        item.baseline.state_basis = StateBasis::Statistical;
        let error = field_with(vec![item])
            .validate()
            .expect_err("历史窗口不足却声称统计显著必须失败");
        assert!(error.to_string().contains("min_history=14"), "{error}");

        let mut item = cell(place, "Japan", 0.5);
        item.baseline.windows = 28;
        item.baseline.zero_windows = 0;
        item.baseline.state_basis = StateBasis::ThinHistory;
        let error = field_with(vec![item])
            .validate()
            .expect_err("历史窗口充足却声称证据不足必须失败");
        assert!(error.to_string().contains("min_history=14"), "{error}");
    }

    #[test]
    fn validate_rejects_unsorted_degenerate_components() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.degenerate_components = vec![ComponentKey::Recency, ComponentKey::Coverage];
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::NotCanonical(_))
        ));
    }

    #[test]
    fn validate_rejects_keyword_index_overflow() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place, "Japan", 0.5);
        item.top_keywords = vec![9];
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::IndexOutOfRange("HeatCell::top_keywords"))
        ));
    }

    fn keyword(term: &str, places: Vec<PlaceId>) -> crate::keyword::KeywordSummary {
        crate::keyword::KeywordSummary {
            term: term.to_owned(),
            lang: crate::lang::Lang::En,
            tf: 2,
            df: 1,
            tf_idf: 0.5,
            burst: 0.0,
            places,
        }
    }

    #[test]
    fn validate_rejects_unquantized_or_non_finite_velocity_z() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut item = cell(place.clone(), "Japan", 0.5);
        item.breakdown.velocity_z = 2.123_456_7;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::NotQuantized(_))
        ));

        let mut item = cell(place, "Japan", 0.5);
        item.breakdown.velocity_z = f32::NAN;
        assert!(matches!(
            field_with(vec![item]).validate(),
            Err(Error::NonFinite {
                field: "breakdown.velocity_z"
            })
        ));
    }

    #[test]
    fn validate_rejects_malformed_algo_version() {
        let mut field = HeatField::empty(window(), "0.3.0", Utc::now());
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
        field.algo_version = "heat-0.4.0+geo-0.2.0+kw-0.2.0".to_owned();
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
        field.algo_version = "heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0+extra-1".to_owned();
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn validate_rejects_unsorted_or_duplicate_keyword_places() {
        let country = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let city = PlaceId::City(CityId::new(1850147).expect("合法"));
        let mut field = field_with(Vec::new());

        field.keywords = vec![keyword("quake", vec![city.clone(), country.clone()])];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));

        field.keywords = vec![keyword("quake", vec![country.clone(), country])];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }

    #[test]
    fn validate_rejects_duplicate_top_keyword_indices() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = field_with(Vec::new());
        field.keywords = vec![keyword("quake", Vec::new())];
        let mut item = cell(place, "Japan", 0.5);
        item.top_keywords = vec![0, 0];
        field.cells = vec![item];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }

    #[test]
    fn validate_rejects_duplicate_place_cells() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = field_with(vec![cell(place.clone(), "Japan", 0.9)]);
        field.cells.push(cell(place, "Japan", 0.5));
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }
}
