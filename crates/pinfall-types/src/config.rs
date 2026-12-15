//! 热度引擎配置：权重、基线、半衰期与状态阈值全部外置，禁止写死在代码里。

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::heat::Normalization;
use crate::time::Granularity;

/// 配置结构版本。
///
/// v2 相对 v1：`baseline_days` 改为按粒度的 `baseline_windows`，新增
/// `min_history_windows`（统计显著所需最小历史窗口数）、`normalization.kind`
/// 与 `hint_radius_km`。v1 配置只保留为显式拒绝用例，代码只加载 v2。
pub const CONFIG_SCHEMA: u16 = 2;

/// 按粒度给出的窗口数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GranularityWindows {
    /// 日窗口。
    pub day: u32,
    /// 周窗口。
    pub week: u32,
    /// 月窗口。
    pub month: u32,
}

impl GranularityWindows {
    /// 取该粒度对应的值。
    ///
    /// 自定义窗口没有对应的粒度规则，按日窗口规则处理；`baseline_from_store`
    /// 本身拒绝为自定义窗口装配基线，因此这里只影响手工构造的输入。
    pub const fn for_granularity(&self, granularity: Granularity) -> u32 {
        match granularity {
            Granularity::Day | Granularity::Custom => self.day,
            Granularity::Week => self.week,
            Granularity::Month => self.month,
        }
    }
}

/// 窗口内归一化配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizationConfig {
    /// 归一化类型。
    pub kind: Normalization,
}

/// 五项分项权重。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatWeights {
    /// 报道数权重。
    #[serde(with = "crate::serde_f32_4dp")]
    pub coverage: f32,
    /// 独立来源数权重。
    #[serde(with = "crate::serde_f32_4dp")]
    pub sources: f32,
    /// 增速权重。
    #[serde(with = "crate::serde_f32_4dp")]
    pub velocity: f32,
    /// 时间衰减权重。
    #[serde(with = "crate::serde_f32_4dp")]
    pub recency: f32,
    /// 集中度权重。
    #[serde(with = "crate::serde_f32_4dp")]
    pub concentration: f32,
}

impl HeatWeights {
    /// 权重之和。
    pub fn sum(&self) -> f32 {
        self.coverage + self.sources + self.velocity + self.recency + self.concentration
    }
}

/// 热点状态阈值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateThresholds {
    /// 新爆发阈值（z-score）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub erupt_z: f32,
    /// 升温阈值（z-score）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub heat_z: f32,
    /// 消退阈值（z-score，负值）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub fade_z: f32,
    /// 持续状态所需连续窗口数。
    pub sustained_windows: u32,
    /// 迁移判定所取的前列地点数。
    pub top_k: usize,
}

/// 关键词抽取参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeywordConfig {
    /// 最小文档频率。
    pub min_df: u32,
    /// 单窗口最多保留词项数。
    pub max_terms: usize,
    /// n-gram 最大阶数。
    pub ngram_max: u8,
    /// 突增基线天数。
    pub burst_baseline_days: u32,
}

/// 热度引擎完整配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatConfig {
    /// 结构版本。
    pub schema: u16,
    /// 五项权重。
    pub weights: HeatWeights,
    /// 按粒度要求的基线窗口数。
    pub baseline_windows: GranularityWindows,
    /// 按粒度要求的统计显著最小历史窗口数。
    pub min_history_windows: GranularityWindows,
    /// 窗口内归一化方式。
    pub normalization: NormalizationConfig,
    /// 地理提示的最大半径（公里）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub hint_radius_km: f32,
    /// 半衰期占窗口长度的比例。
    #[serde(with = "crate::serde_f32_4dp")]
    pub half_life_ratio: f32,
    /// 状态阈值。
    pub state: StateThresholds,
    /// 关键词参数。
    pub keyword: KeywordConfig,
}

impl HeatConfig {
    /// 随二进制内嵌的默认配置。
    pub const EMBEDDED: &'static str = include_str!("../../../assets/heat.config.v2.json");

    /// 解析内嵌默认配置并校验。
    pub fn load_embedded() -> Result<Self> {
        let config: Self = serde_json::from_str(Self::EMBEDDED)?;
        config.validate()?;
        Ok(config)
    }

    /// 该粒度要求的基线窗口数。
    pub const fn baseline_windows_for(&self, granularity: Granularity) -> u32 {
        self.baseline_windows.for_granularity(granularity)
    }

    /// 该粒度要求的统计显著最小历史窗口数。
    pub const fn min_history_windows_for(&self, granularity: Granularity) -> u32 {
        self.min_history_windows.for_granularity(granularity)
    }

    /// 全量校验：权重和、阈值顺序、基线窗口与证据下限。
    pub fn validate(&self) -> Result<()> {
        if self.schema != CONFIG_SCHEMA {
            return Err(Error::UnsupportedSchema {
                found: self.schema,
                supported: CONFIG_SCHEMA,
            });
        }
        let weights = [
            ("weights.coverage", self.weights.coverage),
            ("weights.sources", self.weights.sources),
            ("weights.velocity", self.weights.velocity),
            ("weights.recency", self.weights.recency),
            ("weights.concentration", self.weights.concentration),
        ];
        for (field, value) in weights {
            if !value.is_finite() || value < 0.0 || value > 1.0 {
                return Err(Error::InvalidConfig(format!(
                    "{field} 必须在 0..=1：{value}"
                )));
            }
        }
        let sum = self.weights.sum();
        if (sum - 1.0).abs() > 0.001 {
            return Err(Error::InvalidConfig(format!(
                "权重之和必须为 1，实际 {sum}"
            )));
        }
        if !(self.half_life_ratio > 0.0 && self.half_life_ratio <= 1.0) {
            return Err(Error::InvalidConfig(format!(
                "half_life_ratio 必须在 (0, 1]：{}",
                self.half_life_ratio
            )));
        }
        if !(self.hint_radius_km.is_finite() && self.hint_radius_km > 0.0) {
            return Err(Error::InvalidConfig(format!(
                "hint_radius_km 必须为正：{}",
                self.hint_radius_km
            )));
        }
        let baseline = [
            ("baseline_windows.day", self.baseline_windows.day),
            ("baseline_windows.week", self.baseline_windows.week),
            ("baseline_windows.month", self.baseline_windows.month),
        ];
        for (field, value) in baseline {
            if value == 0 {
                return Err(Error::InvalidConfig(format!("{field} 必须为正")));
            }
        }
        let min_history = [
            ("min_history_windows.day", self.min_history_windows.day),
            ("min_history_windows.week", self.min_history_windows.week),
            ("min_history_windows.month", self.min_history_windows.month),
        ];
        for (field, value) in min_history {
            if value == 0 {
                return Err(Error::InvalidConfig(format!("{field} 必须为正")));
            }
        }
        // 月窗口样本本来就少：少于 6 个历史窗口时不得自称统计显著。
        if self.baseline_windows.month < 6 || self.min_history_windows.month < 6 {
            return Err(Error::InvalidConfig(
                "月粒度基线窗口与最小历史窗口都必须至少为 6".to_owned(),
            ));
        }
        if self.min_history_windows.day > self.baseline_windows.day
            || self.min_history_windows.week > self.baseline_windows.week
            || self.min_history_windows.month > self.baseline_windows.month
        {
            return Err(Error::InvalidConfig(
                "min_history_windows 不得超过对应粒度的 baseline_windows".to_owned(),
            ));
        }
        if !(self.state.fade_z < self.state.heat_z && self.state.heat_z < self.state.erupt_z) {
            return Err(Error::InvalidConfig(
                "状态阈值必须满足 fade_z < heat_z < erupt_z".to_owned(),
            ));
        }
        if self.state.sustained_windows == 0 || self.state.top_k == 0 {
            return Err(Error::InvalidConfig(
                "sustained_windows 与 top_k 必须为正".to_owned(),
            ));
        }
        if self.keyword.min_df == 0 || self.keyword.max_terms == 0 || self.keyword.ngram_max < 2 {
            return Err(Error::InvalidConfig(
                "关键词参数非法：min_df/max_terms 必须为正，ngram_max 至少为 2".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_config_is_valid() {
        let config = HeatConfig::load_embedded().expect("内嵌配置必须合法");
        assert_eq!(config.schema, CONFIG_SCHEMA);
        assert_eq!(config.baseline_windows.day, 28);
        assert_eq!(config.baseline_windows.week, 8);
        assert_eq!(config.baseline_windows.month, 8);
        assert_eq!(config.min_history_windows.day, 14);
        assert_eq!(config.normalization.kind, Normalization::MinMax);
        assert!((config.weights.sum() - 1.0).abs() < 0.001);
    }

    #[test]
    fn schema_v1_is_rejected() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.schema = 1;
        assert!(matches!(
            config.validate(),
            Err(Error::UnsupportedSchema {
                found: 1,
                supported: 2
            })
        ));
    }

    #[test]
    fn rejects_broken_thresholds() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.state.erupt_z = 0.5;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn rejects_weight_sum_off_by_more_than_tolerance() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.weights.coverage = 0.5;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn rejects_month_history_below_six() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.min_history_windows.month = 5;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));

        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.baseline_windows.month = 5;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn rejects_min_history_above_baseline() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.min_history_windows.day = config.baseline_windows.day + 1;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }

    #[test]
    fn rejects_non_positive_hint_radius() {
        let mut config = HeatConfig::load_embedded().expect("内嵌配置合法");
        config.hint_radius_km = 0.0;
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }
}
