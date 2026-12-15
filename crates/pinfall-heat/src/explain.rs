//! 可解释性：把 [`HeatCell`] 拆成五项贡献，供检查器直接展示。
//!
//! `share` 是该分项加权值占窗口内该地点总加权分的比例，揭示「为什么热」；
//! `heat` 本身仍由窗口内 min-max 得出，只用于相对视觉表达。

use std::fmt;

use pinfall_types::{HeatCell, HeatConfig, HeatField, HotState, PlaceId, Trend};

/// 五项分项之一。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    /// 报道数。
    Coverage,
    /// 独立来源数（按 `PublisherId` 去重）。
    Sources,
    /// 相对基线的增速。
    Velocity,
    /// 时间衰减。
    Recency,
    /// 地点内集中度。
    Concentration,
}

impl Component {
    /// 与 `Breakdown` 字段一致的稳定键名。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Coverage => "coverage",
            Self::Sources => "sources",
            Self::Velocity => "velocity",
            Self::Recency => "recency",
            Self::Concentration => "concentration",
        }
    }

    /// 面向用户的中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Coverage => "报道数",
            Self::Sources => "独立来源",
            Self::Velocity => "相对基线增速",
            Self::Recency => "时间衰减",
            Self::Concentration => "集中度",
        }
    }
}

/// 单个分项的贡献明细。
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentContribution {
    /// 分项。
    pub component: Component,
    /// 归一化分值，0..=1。
    pub score: f32,
    /// 配置中的权重。
    pub weight: f32,
    /// `score × weight`。
    pub weighted: f32,
    /// 占本地点总加权分的比例，0..=1。
    pub share: f32,
    /// 人类可读的原始量说明。
    pub raw: String,
}

/// 单个地点的完整解释。
#[derive(Debug, Clone, PartialEq)]
pub struct HeatExplanation {
    /// 地点。
    pub place: PlaceId,
    /// 英文名。
    pub name_en: String,
    /// 中文名。
    pub name_zh: String,
    /// 归一化热度。
    pub heat: f32,
    /// 热点状态。
    pub state: HotState,
    /// 趋势。
    pub trend: Trend,
    /// 五项贡献，顺序固定。
    pub contributions: Vec<ComponentContribution>,
}

/// 查询 `place` 的人类可读分解；地点不在场中时返回 `None`。
pub fn explain(field: &HeatField, config: &HeatConfig, place: &PlaceId) -> Option<HeatExplanation> {
    field
        .cell(place)
        .map(|cell| HeatExplanation::from_cell(cell, config))
}

impl HeatExplanation {
    fn from_cell(cell: &HeatCell, config: &HeatConfig) -> Self {
        let breakdown = &cell.breakdown;
        let weights = &config.weights;
        let entries = [
            (
                Component::Coverage,
                breakdown.coverage,
                weights.coverage,
                format!("{} 篇报道", breakdown.coverage_raw),
            ),
            (
                Component::Sources,
                breakdown.sources,
                weights.sources,
                format!("{} 个独立来源", breakdown.sources_raw),
            ),
            (
                Component::Velocity,
                breakdown.velocity,
                weights.velocity,
                format!("z = {:+.4}", breakdown.velocity_z),
            ),
            (
                Component::Recency,
                breakdown.recency,
                weights.recency,
                format!("衰减后新鲜度 {:.4}", breakdown.recency),
            ),
            (
                Component::Concentration,
                breakdown.concentration,
                weights.concentration,
                format!("Top1 占比 {:.4}", breakdown.concentration_raw),
            ),
        ];

        let weighted: Vec<f64> = entries
            .iter()
            .map(|(_, score, weight, _)| f64::from(*score) * f64::from(*weight))
            .collect();
        let total: f64 = weighted.iter().sum();
        let contributions = entries
            .into_iter()
            .zip(weighted)
            .map(
                |((component, score, weight, raw), weighted)| ComponentContribution {
                    component,
                    score,
                    weight,
                    weighted: weighted as f32,
                    share: if total > 0.0 {
                        (weighted / total) as f32
                    } else {
                        0.0
                    },
                    raw,
                },
            )
            .collect();

        Self {
            place: cell.place.clone(),
            name_en: cell.name_en.clone(),
            name_zh: cell.name_zh.clone(),
            heat: cell.heat,
            state: cell.state,
            trend: cell.trend,
            contributions,
        }
    }
}

impl fmt::Display for HeatExplanation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "{} / {} · 热度 {:.4} · {} · {}",
            self.name_en,
            self.name_zh,
            self.heat,
            state_label(self.state),
            trend_label(self.trend)
        )?;
        for item in &self.contributions {
            writeln!(
                formatter,
                "  {:<13} 分值 {:.4} × 权重 {:.2} = {:.4} · 占比 {:>5.1}% · {}",
                item.component.key(),
                item.score,
                item.weight,
                item.weighted,
                item.share * 100.0,
                item.raw
            )?;
        }
        Ok(())
    }
}

/// 状态的中文文案。
pub const fn state_label(state: HotState) -> &'static str {
    match state {
        HotState::Unknown => "基线不足",
        HotState::New => "首次出现",
        HotState::Erupting => "爆发",
        HotState::Sustained => "持续",
        HotState::Heating => "升温",
        HotState::Cooling => "降温",
        HotState::Fading => "消退",
        HotState::Migrated => "迁移",
    }
}

/// 趋势的中文文案。
pub const fn trend_label(trend: Trend) -> &'static str {
    match trend {
        Trend::Up => "上升",
        Trend::Flat => "平稳",
        Trend::Down => "下降",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::CityId;

    use crate::{compute, scenarios};

    fn tokyo_field() -> (HeatField, HeatConfig) {
        let input = scenarios::erupting();
        let config = scenarios::config();
        let field = compute(&input, &config).expect("场景必须可计算");
        (field, config)
    }

    #[test]
    fn explain_returns_five_contributions() {
        let (field, config) = tokyo_field();
        let place = PlaceId::City(CityId::new(1850147).expect("固定城市"));
        let explanation = explain(&field, &config, &place).expect("东京必须存在");
        assert_eq!(explanation.contributions.len(), 5);
        let total: f32 = explanation
            .contributions
            .iter()
            .map(|item| item.share)
            .sum();
        assert!((total - 1.0).abs() < 0.01, "贡献占比之和应接近 1：{total}");
        let text = explanation.to_string();
        assert!(text.contains("coverage"), "{text}");
        assert!(text.contains("Tokyo"), "{text}");
        assert!(text.contains("篇报道"), "{text}");
    }

    #[test]
    fn unknown_state_has_an_explicit_label() {
        assert_eq!(state_label(HotState::Unknown), "基线不足");
        assert_ne!(HotState::Unknown, HotState::Sustained);
    }

    #[test]
    fn explain_missing_place_is_none() {
        let (field, config) = tokyo_field();
        let missing = PlaceId::City(CityId::new(1).expect("固定城市"));
        assert!(explain(&field, &config, &missing).is_none());
    }
}
