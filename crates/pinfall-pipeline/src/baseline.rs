//! 从已保存快照装配基线：只做历史覆盖量的均值/标准差聚合，z-score 仍由 S4 引擎负责。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_store::{Store, StoreError};
use pinfall_types::{Baseline, Error as ContractError, PlaceBaseline, PlaceId, Window, round4};

use crate::error::{PipelineError, PipelineResult};

/// 按配置的基线天数读取之前的历史窗口，装配 `Baseline`。
///
/// 缺失的窗口直接停止回溯（历史不连续时不做插值、不伪造样本）；
/// 没有任何历史时返回空基线，由热度引擎按冷启动处理。
pub fn baseline_from_store(
    store: &Store,
    window: &Window,
    baseline_days: u32,
) -> PipelineResult<Baseline> {
    let window_hours = window.granularity.nominal_hours().ok_or_else(|| {
        PipelineError::Contract(ContractError::InvalidConfig(
            "自定义窗口无法推算基线窗口数，请使用 day/week/month 粒度".to_owned(),
        ))
    })?;
    let window_hours = u32::try_from(window_hours).map_err(|_| {
        PipelineError::Contract(ContractError::InvalidConfig(
            "窗口长度超出基线可表达范围".to_owned(),
        ))
    })?;
    let samples = (baseline_days.saturating_mul(24) / window_hours.max(1)).max(1);

    let mut coverage: BTreeMap<PlaceId, Vec<f32>> = BTreeMap::new();
    let mut previous_ranking = Vec::new();
    let mut previous = window.clone();
    let mut used_windows = 0u32;
    for _ in 0..samples {
        previous = previous.previous();
        match store.snapshot(&previous) {
            Ok(snapshot) => {
                let settings = store.settings();
                if snapshot.algo_version != settings.algo_version
                    || snapshot.config_hash != settings.config_hash
                {
                    return Err(PipelineError::Contract(ContractError::InvalidConfig(
                        format!(
                            "基线快照 {} 的算法版本/配置指纹与当前不一致，拒绝混合统计",
                            previous.start_utc.to_rfc3339()
                        ),
                    )));
                }
                if used_windows == 0 {
                    previous_ranking = snapshot
                        .field
                        .cells
                        .iter()
                        .map(|cell| cell.place.clone())
                        .collect();
                }

                let mut present = BTreeSet::new();
                for cell in &snapshot.field.cells {
                    present.insert(cell.place.clone());
                    coverage
                        .entry(cell.place.clone())
                        .or_insert_with(|| vec![0.0; used_windows as usize])
                        .push(cell.breakdown.coverage_raw as f32);
                }
                for (place, values) in &mut coverage {
                    if !present.contains(place) {
                        values.push(0.0);
                    }
                }
                used_windows += 1;
            }
            Err(StoreError::SnapshotMissing(_)) => break,
            Err(err) => return Err(PipelineError::Store(err)),
        }
    }

    tracing::debug!(
        window = %window.start_utc.to_rfc3339(),
        requested = samples,
        used = used_windows,
        places = coverage.len(),
        "装配热度基线"
    );

    let per_place = coverage
        .into_iter()
        .map(|(place, values)| {
            let count = values.len() as f32;
            let mean = values.iter().copied().sum::<f32>() / count;
            let variance = values
                .iter()
                .map(|value| (value - mean).powi(2))
                .sum::<f32>()
                / count;
            (
                place,
                PlaceBaseline {
                    mean_coverage: round4(mean),
                    std_coverage: round4(variance.sqrt()),
                    samples: values.len() as u32,
                },
            )
        })
        .collect();

    Ok(Baseline {
        baseline_days,
        window_samples: used_windows,
        previous_ranking,
        per_place,
    })
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use pinfall_store::SnapshotMeta;
    use pinfall_types::{
        AlgoVersion, Breakdown, CityId, Granularity, HeatCell, HeatField, HotState, Trend,
    };

    use super::*;

    fn place(id: i64) -> PlaceId {
        PlaceId::City(CityId::new(id).expect("测试地点编号合法"))
    }

    fn save_field(store: &Store, window: &Window, cells: Vec<(PlaceId, u32)>) {
        let mut field = HeatField::empty(
            window.clone(),
            AlgoVersion::current().to_string(),
            window.end_utc,
        );
        field.cells = cells
            .into_iter()
            .map(|(place, coverage)| HeatCell {
                place,
                name_en: "test".to_owned(),
                name_zh: "测试".to_owned(),
                lat: 0.0,
                lon: 0.0,
                heat: 1.0,
                breakdown: Breakdown {
                    coverage: 1.0,
                    sources: 1.0,
                    velocity: 0.0,
                    recency: 0.0,
                    concentration: 0.0,
                    coverage_raw: coverage,
                    sources_raw: 1,
                    velocity_z: 0.0,
                    concentration_raw: 0.0,
                },
                top_keywords: Vec::new(),
                state: HotState::Unknown,
                trend: Trend::Flat,
                doc_count: coverage,
                independent_sources: 1,
            })
            .collect();
        let meta = SnapshotMeta::new(store.settings().config_hash.clone(), Vec::new());
        store.save_snapshot(&field, &meta).expect("保存测试快照");
    }

    #[test]
    fn absent_place_is_a_zero_sample_and_previous_ranking_is_exact() {
        let store = Store::open_in_memory().expect("内存库");
        let current = Window::ending_at(
            Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
                .single()
                .expect("固定时刻"),
            Granularity::Day,
        )
        .expect("固定窗口");
        let latest = current.previous();
        let oldest = latest.previous();
        let present = place(1);
        let other = place(2);
        save_field(&store, &latest, vec![(present.clone(), 5)]);
        save_field(&store, &oldest, vec![(other, 3)]);

        let baseline = baseline_from_store(&store, &current, 28).expect("装配基线");
        let stats = baseline.get(&present).expect("已出现地点有统计");
        assert_eq!(stats.samples, 2);
        assert_eq!(stats.mean_coverage, 2.5);
        assert_eq!(stats.std_coverage, 2.5);
        assert_eq!(baseline.window_samples, 2);
        assert_eq!(baseline.previous_ranking, vec![present]);

        let never_seen = baseline
            .stat(&place(3))
            .expect("连续历史中的新地点按全零处理");
        assert_eq!(never_seen.samples, 2);
        assert_eq!(never_seen.mean_coverage, 0.0);
        assert_eq!(never_seen.std_coverage, 0.0);
    }
}
