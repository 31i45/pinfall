//! 热点状态机：由 z-score 阈值、基线证据等级与前后窗口 top-k 成员变化共同判定。
//!
//! 判定优先级（自上而下，先命中先返回）：
//!
//! 1. 无基线（`state_basis == NoBaseline`）→ `Unknown`；
//! 2. 该地点在全部历史窗口缺席（`NoHistory`）：进入当窗 top-k → `New`，否则 `Unknown`；
//! 3. `z <= fade_z` → 证据达到统计口径（`Statistical`/`EventOnly`）为 `Fading`，
//!    仅 `ThinHistory` 时为 `Cooling`；
//! 4. `z >= erupt_z` → 证据达到统计口径为 `Erupting`，`ThinHistory` 时最多 `Heating`；
//! 5. `|z| < heat_z` 且历史窗口数不足 `sustained_windows` → `Unknown`；
//! 6. 当前 top-k 成员关系相对前一窗口发生变化 → `Migrated`；
//! 7. `z >= heat_z` → `Heating`；
//! 8. `z <= -heat_z` → `Cooling`；
//! 9. 其余（`|z| < heat_z`）且证据达到统计口径 → `Sustained`，否则 `Unknown`。
//!
//! 没有足够历史证据时不得把低信号地点标为 `Sustained`、`Migrated` 或 `Erupting`；
//! 首次出现的地点不得直接判为 `Erupting`（旧实现由零方差饱和规则误判）。
//!
//! 边界语义：阈值比较全部为闭区间（`>=`/`<=`），因此 `z` 恰为 `±heat_z`、`±erupt_z`
//! 时分别落入 `Heating`/`Cooling`、`Erupting`/`Fading`。

use pinfall_types::{CellBaseline, HotState, StateBasis, StateThresholds, Trend};

/// 判定单个地点的状态。
///
/// `z` 必须是已量化到 4 位小数的存储值，保证解释文案与判定使用同一数字；
/// `baseline` 是同一单元里记录的基线证据，判定不再回查历史。
pub(crate) fn classify(
    z: f32,
    baseline: &CellBaseline,
    in_current_topk: bool,
    in_previous_topk: bool,
    thresholds: &StateThresholds,
) -> HotState {
    let history_windows = baseline.history_windows();
    match baseline.state_basis {
        StateBasis::NoBaseline => return HotState::Unknown,
        StateBasis::NoHistory => {
            return if in_current_topk {
                HotState::New
            } else {
                HotState::Unknown
            };
        }
        StateBasis::ThinHistory | StateBasis::Statistical | StateBasis::EventOnly => {}
    }
    let statistical = matches!(
        baseline.state_basis,
        StateBasis::Statistical | StateBasis::EventOnly
    );
    if z <= thresholds.fade_z {
        return if statistical {
            HotState::Fading
        } else {
            HotState::Cooling
        };
    }
    if z >= thresholds.erupt_z {
        return if statistical {
            HotState::Erupting
        } else {
            HotState::Heating
        };
    }
    if z.abs() < thresholds.heat_z && history_windows < thresholds.sustained_windows {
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
    if statistical {
        HotState::Sustained
    } else {
        HotState::Unknown
    }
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
    use pinfall_types::{HeatConfig, StateBasis};

    fn thresholds() -> StateThresholds {
        HeatConfig::load_embedded().expect("内嵌配置合法").state
    }

    fn cell_baseline(windows: u32, zero_windows: u32, std: f32) -> CellBaseline {
        CellBaseline {
            windows,
            zero_windows,
            mean_coverage: 10.0,
            std_coverage: std,
            state_basis: if windows == 0 {
                StateBasis::NoBaseline
            } else if zero_windows >= windows {
                StateBasis::NoHistory
            } else if std == 0.0 {
                StateBasis::EventOnly
            } else {
                StateBasis::Statistical
            },
            z_saturated: std == 0.0,
        }
    }

    fn state(z: f32, windows: u32, in_current_topk: bool, in_previous_topk: bool) -> HotState {
        let stats = cell_baseline(windows, 0, 2.0);
        classify(z, &stats, in_current_topk, in_previous_topk, &thresholds())
    }

    fn state_with(baseline: CellBaseline, z: f32, current: bool, previous: bool) -> HotState {
        classify(z, &baseline, current, previous, &thresholds())
    }

    #[test]
    fn covers_all_states() {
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
        for (z, windows, current, previous, expected) in cases {
            assert_eq!(
                state(z, windows, current, previous),
                expected,
                "z={z} windows={windows} current={current} previous={previous}"
            );
        }
    }

    #[test]
    fn zero_history_in_topk_is_new() {
        let no_history = cell_baseline(28, 28, 0.0);
        assert_eq!(
            state_with(no_history, 3.0, true, false),
            HotState::New,
            "首次出现只允许判 New，不得直接 Erupting"
        );
        assert_eq!(state_with(no_history, 3.0, false, false), HotState::Unknown);
    }

    #[test]
    fn zero_variance_is_event_only_and_never_erupts_on_first_sight() {
        let event_only = cell_baseline(28, 2, 0.0);
        assert_eq!(
            state_with(event_only, 3.0, true, true),
            HotState::Erupting,
            "有足够历史且明确饱和时仍可判爆发"
        );
        // 零方差且当窗数值与历史常量完全相同：持平是可证实的，不是猜测。
        assert_eq!(state_with(event_only, 0.0, true, true), HotState::Sustained);
    }

    #[test]
    fn thin_history_cannot_erupt_or_sustain() {
        let mut thin = cell_baseline(3, 0, 2.0);
        thin.state_basis = StateBasis::ThinHistory;
        assert_eq!(state_with(thin, 9.0, true, true), HotState::Heating);
        assert_eq!(state_with(thin, -9.0, true, true), HotState::Cooling);
        assert_eq!(state_with(thin, 0.0, true, true), HotState::Unknown);
    }

    #[test]
    fn threshold_boundaries_are_inclusive() {
        assert_eq!(state(3.0, 28, true, true), HotState::Erupting);
        assert_eq!(state(2.9999, 28, true, true), HotState::Heating);
        assert_eq!(state(1.0, 28, true, true), HotState::Heating);
        assert_eq!(state(0.9999, 28, true, true), HotState::Sustained);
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
    fn sustained_requires_enough_baseline_windows() {
        assert_eq!(state(0.0, 3, true, true), HotState::Sustained);
        assert_eq!(state(0.0, 2, true, true), HotState::Unknown);
    }

    #[test]
    fn low_z_with_insufficient_history_is_unknown_before_migration() {
        assert_eq!(state(0.4, 2, true, false), HotState::Unknown);
        assert_eq!(state(-0.4, 2, false, true), HotState::Unknown);
    }

    #[test]
    fn strong_evidence_requires_min_history() {
        let mut thin = cell_baseline(1, 0, 2.0);
        thin.state_basis = StateBasis::ThinHistory;
        assert_eq!(state_with(thin, 3.0, true, true), HotState::Heating);
        assert_eq!(state_with(thin, -3.0, true, true), HotState::Cooling);
        assert_eq!(state_with(thin, 1.0, true, true), HotState::Heating);
        assert_eq!(state_with(thin, -1.0, true, true), HotState::Cooling);
    }

    #[test]
    fn missing_baseline_is_unknown_regardless_of_topk_and_z() {
        let thresholds = thresholds();
        let empty = CellBaseline::empty();
        assert_eq!(
            classify(0.0, &empty, true, false, &thresholds),
            HotState::Unknown
        );
        assert_eq!(
            classify(17.5, &empty, true, true, &thresholds),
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
