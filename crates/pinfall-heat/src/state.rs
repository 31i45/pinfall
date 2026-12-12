//! 热点状态机：由 z-score 阈值与前后窗口 top-k 成员变化共同判定。
//!
//! 判定优先级（自上而下，先命中先返回）：
//!
//! 1. 无基线（`samples == 0`）→ `Unknown`；
//! 2. `z <= fade_z` → `Fading`；
//! 3. `z >= erupt_z` → `Erupting`；
//! 4. `|z| < heat_z` 且基线样本数不足 `sustained_windows` → `Unknown`；
//! 5. 当前 top-k 成员关系相对前一窗口发生变化 → `Migrated`；
//! 6. `z >= heat_z` → `Heating`；
//! 7. `z <= -heat_z` → `Cooling`；
//! 8. 其余（`|z| < heat_z`）且基线样本数达到 `sustained_windows` → `Sustained`。
//!
//! 没有足够历史证据时不得把低信号地点标为 `Sustained` 或 `Migrated`；强爆发、
//! 强消退以及明确的升温/降温信号仍按阈值判定。
//!
//! 边界语义：阈值比较全部为闭区间（`>=`/`<=`），因此 `z` 恰为 `±heat_z`、`±erupt_z`
//! 时分别落入 `Heating`/`Cooling`、`Erupting`/`Fading`。

use pinfall_types::{HotState, PlaceBaseline, StateThresholds, Trend};

/// 判定单个地点的状态。
///
/// `z` 必须是已量化到 4 位小数的存储值，保证解释文案与判定使用同一数字。
pub(crate) fn classify(
    z: f32,
    baseline: Option<&PlaceBaseline>,
    in_current_topk: bool,
    in_previous_topk: bool,
    thresholds: &StateThresholds,
) -> HotState {
    let samples = baseline.map_or(0, |stats| stats.samples);
    if samples == 0 {
        return HotState::Unknown;
    }
    if z <= thresholds.fade_z {
        return HotState::Fading;
    }
    if z >= thresholds.erupt_z {
        return HotState::Erupting;
    }
    if z.abs() < thresholds.heat_z && samples < thresholds.sustained_windows {
        return HotState::Unknown;
    }
    if in_current_topk != in_previous_topk {
        return HotState::Migrated;
    }
    if z >= thresholds.heat_z {
        return HotState::Heating;
    }
    if z <= -thresholds.heat_z {
        return HotState::Cooling;
    }
    HotState::Sustained
}

/// 趋势方向：z 的符号，零视为平稳。
pub(crate) fn trend(z: f32) -> Trend {
    if z > 0.0 {
        Trend::Up
    } else if z < 0.0 {
        Trend::Down
    } else {
        Trend::Flat
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::HeatConfig;

    fn thresholds() -> StateThresholds {
        HeatConfig::load_embedded().expect("内嵌配置合法").state
    }

    fn baseline(samples: u32) -> PlaceBaseline {
        PlaceBaseline {
            mean_coverage: 10.0,
            std_coverage: 2.0,
            samples,
        }
    }

    fn state(z: f32, samples: u32, in_current_topk: bool, in_previous_topk: bool) -> HotState {
        let stats = baseline(samples);
        classify(
            z,
            Some(&stats),
            in_current_topk,
            in_previous_topk,
            &thresholds(),
        )
    }

    #[test]
    fn covers_all_seven_states() {
        let cases = [
            (0.0, 2, true, true, HotState::Unknown),
            (17.5, 28, true, true, HotState::Erupting),
            (0.4, 28, true, true, HotState::Sustained),
            (2.0, 28, true, true, HotState::Heating),
            (-2.0, 28, true, true, HotState::Cooling),
            (-4.0, 28, true, true, HotState::Fading),
            (0.5, 28, true, false, HotState::Migrated),
            (0.5, 28, false, true, HotState::Migrated),
        ];
        for (z, samples, current, previous, expected) in cases {
            assert_eq!(
                state(z, samples, current, previous),
                expected,
                "z={z} samples={samples} current={current} previous={previous}"
            );
        }
    }

    #[test]
    fn threshold_boundaries_are_inclusive() {
        // 上边界：z = erupt_z 爆发，略低于则最高只能到升温。
        assert_eq!(state(3.0, 28, true, true), HotState::Erupting);
        assert_eq!(state(2.9999, 28, true, true), HotState::Heating);
        // z = heat_z 升温，略低则视为与基线持平。
        assert_eq!(state(1.0, 28, true, true), HotState::Heating);
        assert_eq!(state(0.9999, 28, true, true), HotState::Sustained);
        // 负边界对称。
        assert_eq!(state(-0.9999, 28, true, true), HotState::Sustained);
        assert_eq!(state(-1.0, 28, true, true), HotState::Cooling);
        assert_eq!(state(-2.9999, 28, true, true), HotState::Cooling);
        assert_eq!(state(-3.0, 28, true, true), HotState::Fading);
    }

    #[test]
    fn z_extremes_outrank_migration() {
        assert_eq!(state(3.5, 28, true, false), HotState::Erupting);
        assert_eq!(state(-3.5, 28, false, true), HotState::Fading);
    }

    #[test]
    fn sustained_requires_enough_baseline_samples() {
        assert_eq!(state(0.0, 3, true, true), HotState::Sustained);
        assert_eq!(state(0.0, 2, true, true), HotState::Unknown);
    }

    #[test]
    fn low_z_with_insufficient_samples_is_unknown_before_migration() {
        assert_eq!(state(0.4, 2, true, false), HotState::Unknown);
        assert_eq!(state(-0.4, 2, false, true), HotState::Unknown);
    }

    #[test]
    fn strong_evidence_does_not_require_sustained_windows() {
        assert_eq!(state(3.0, 1, true, true), HotState::Erupting);
        assert_eq!(state(-3.0, 1, true, true), HotState::Fading);
        assert_eq!(state(1.0, 1, true, true), HotState::Heating);
        assert_eq!(state(-1.0, 1, true, true), HotState::Cooling);
    }

    #[test]
    fn missing_baseline_is_unknown_regardless_of_topk_and_z() {
        let thresholds = thresholds();
        assert_eq!(
            classify(0.0, None, true, false, &thresholds),
            HotState::Unknown
        );
        assert_eq!(
            classify(0.0, None, false, false, &thresholds),
            HotState::Unknown
        );
        assert_eq!(
            classify(17.5, None, true, true, &thresholds),
            HotState::Unknown
        );
        let empty = PlaceBaseline {
            mean_coverage: 0.0,
            std_coverage: 0.0,
            samples: 0,
        };
        assert_eq!(
            classify(-4.0, Some(&empty), false, true, &thresholds),
            HotState::Unknown
        );
    }

    #[test]
    fn trend_follows_sign() {
        assert_eq!(trend(0.1), Trend::Up);
        assert_eq!(trend(-0.1), Trend::Down);
        assert_eq!(trend(0.0), Trend::Flat);
    }
}
