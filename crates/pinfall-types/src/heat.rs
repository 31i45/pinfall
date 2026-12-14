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
pub const SCHEMA_VERSION: u16 = 2;

/// 热点状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotState {
    /// 基线不足：没有足够历史证据判定热点状态。
    Unknown,
    /// 新爆发：相对已有基线突增显著。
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
    /// 归一化热度，0..=1。
    #[serde(with = "crate::serde_f32_4dp")]
    pub heat: f32,
    /// 分项明细。
    pub breakdown: Breakdown,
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
}

/// 基线数据：地点列表按稳定序排列，保证确定性。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    /// 基线覆盖天数。
    pub baseline_days: u32,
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
}

/// 一个窗口的完整热度场。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatField {
    /// 结构版本，固定为 [`SCHEMA_VERSION`]。
    pub schema: u16,
    /// 生成本数据的算法版本组合，例如 `heat-0.3.0+geo-0.2.0+kw-0.2.0`。
    pub algo_version: String,
    /// 统计窗口。
    pub window: Window,
    /// 生成时刻（UTC）。
    pub generated_at: DateTime<Utc>,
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

    /// 全量校验：版本、窗口、数值范围与量化、索引与排序。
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

        let mut previous: Option<&HeatCell> = None;
        let mut seen_places = BTreeSet::new();
        for cell in &self.cells {
            if !seen_places.insert(&cell.place) {
                return Err(Error::NotCanonical("HeatField::cells 含重复 PlaceId"));
            }
            check_unit("heat", cell.heat)?;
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

    fn cell(place: PlaceId, name: &str, heat: f32) -> HeatCell {
        HeatCell {
            place,
            name_en: name.to_owned(),
            name_zh: name.to_owned(),
            lat: 0.0,
            lon: 0.0,
            heat,
            breakdown: breakdown(),
            top_keywords: Vec::new(),
            state: HotState::Heating,
            trend: Trend::Up,
            doc_count: 12,
            independent_sources: 5,
        }
    }

    #[test]
    fn empty_field_is_valid() {
        let field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        field.validate().expect("空场必须合法");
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
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        field.cells = cells;
        field.validate().expect("排序后必须合法");
    }

    #[test]
    fn validate_rejects_unquantized_and_out_of_range() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        field.cells = vec![cell(place.clone(), "Japan", 0.123_456_78)];
        assert!(matches!(field.validate(), Err(Error::NotQuantized(_))));
        field.cells = vec![cell(place, "Japan", 1.5)];
        assert!(matches!(field.validate(), Err(Error::OutOfRange { .. })));
    }

    #[test]
    fn validate_rejects_keyword_index_overflow() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        let mut item = cell(place, "Japan", 0.5);
        item.top_keywords = vec![9];
        field.cells = vec![item];
        assert!(matches!(
            field.validate(),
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
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        let mut item = cell(place.clone(), "Japan", 0.5);
        item.breakdown.velocity_z = 2.123_456_7;
        field.cells = vec![item];
        assert!(matches!(field.validate(), Err(Error::NotQuantized(_))));

        let mut item = cell(place, "Japan", 0.5);
        item.breakdown.velocity_z = f32::NAN;
        field.cells = vec![item];
        assert!(matches!(
            field.validate(),
            Err(Error::NonFinite {
                field: "breakdown.velocity_z"
            })
        ));
    }

    #[test]
    fn validate_rejects_malformed_algo_version() {
        let mut field = HeatField::empty(window(), "0.3.0", Utc::now());
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
        field.algo_version = "heat-0.3.0+geo-0.2.0+kw-0.2.0+extra-1".to_owned();
        assert!(matches!(field.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn validate_rejects_unsorted_or_duplicate_keyword_places() {
        let country = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let city = PlaceId::City(CityId::new(1850147).expect("合法"));
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());

        field.keywords = vec![keyword("quake", vec![city.clone(), country.clone()])];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));

        field.keywords = vec![keyword("quake", vec![country.clone(), country])];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }

    #[test]
    fn validate_rejects_duplicate_top_keyword_indices() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        field.keywords = vec![keyword("quake", Vec::new())];
        let mut item = cell(place, "Japan", 0.5);
        item.top_keywords = vec![0, 0];
        field.cells = vec![item];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }

    #[test]
    fn validate_rejects_duplicate_place_cells() {
        let place = PlaceId::Country(CountryCode::new("JP").expect("合法"));
        let mut field = HeatField::empty(window(), "heat-0.3.0+geo-0.2.0+kw-0.2.0", Utc::now());
        field.cells = vec![cell(place.clone(), "Japan", 0.9), cell(place, "Japan", 0.5)];
        assert!(matches!(field.validate(), Err(Error::NotCanonical(_))));
    }
}
