//! 从已保存快照装配基线：只做历史覆盖量的均值/标准差聚合，z-score 与证据等级仍由 S4 引擎负责。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_store::{Store, StoreError};
use pinfall_types::{
    Baseline, Error as ContractError, HeatConfig, PlaceBaseline, PlaceId, Window, round4,
};

use crate::error::{PipelineError, PipelineResult};

/// 按配置的粒度基线窗口数读取之前的历史窗口，装配 `Baseline`。
///
/// 只消费 [`Store::snapshot`]（已含 `ensure_current`：算法版本与配置指纹不符会显式失败），
/// 因此旧版本快照不会混进基线。缺失的窗口直接停止回溯（历史不连续时不做插值、不伪造
/// 样本）；没有任何历史时返回空基线，由热度引擎把 `state_basis` 写成 `NoBaseline`。
pub fn baseline_from_store(
    store: &Store,
    window: &Window,
    config: &HeatConfig,
) -> PipelineResult<Baseline> {
    if window.granularity.nominal_hours().is_none() {
        return Err(PipelineError::Contract(ContractError::InvalidConfig(
            "自定义窗口无法推算基线窗口数，请使用 day/week/month 粒度".to_owned(),
        )));
    }
    let requested = config.baseline_windows_for(window.granularity);
    let samples = requested.max(1);

    let mut coverage: BTreeMap<PlaceId, Vec<f32>> = BTreeMap::new();
    let mut previous_ranking = Vec::new();
    let mut previous = window.clone();
    let mut used_windows = 0u32;
    for _ in 0..samples {
        previous = previous.previous();
        match store.snapshot(&previous) {
            Ok(snapshot) => {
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

    if used_windows < requested {
        // 证据不足必须显式：调用方据此得到 ThinHistory/NoHistory，而不是伪造统计显著。
        tracing::warn!(
            window = %window.start_utc.to_rfc3339(),
            requested,
            used = used_windows,
            "基线历史不完整：缺失窗口不插值，证据等级将下调"
        );
    }
    tracing::debug!(
        window = %window.start_utc.to_rfc3339(),
        requested,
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
            let zero_windows = values.iter().filter(|value| **value == 0.0).count();
            (
                place,
                PlaceBaseline {
                    mean_coverage: round4(mean),
                    std_coverage: round4(variance.sqrt()),
                    samples: values.len() as u32,
                    zero_windows: u32::try_from(zero_windows).unwrap_or(u32::MAX),
                },
            )
        })
        .collect();

    Ok(Baseline {
        requested_windows: requested,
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
        AlgoVersion, Breakdown, CellBaseline, CityId, Granularity, HeatCell, HeatField, HotState,
        Trend,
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
        field.provenance = pinfall_types::Provenance {
            input_documents: 5,
            publishers: 1,
            unanchored_documents: 0,
            deduplicated_documents: 0,
            gdelt_batches_observed: 0,
            gdelt_batches_expected: None,
            normalization: pinfall_types::Normalization::MinMax,
            time_quality: pinfall_types::TimeQualityDistribution {
                precisely_published: 5,
                day_only: 0,
                batch_only: 0,
            },
            baseline_windows: 2,
            min_history_windows: 14,
            sustained_windows_reachable: false,
        };
        field.cells = cells
            .into_iter()
            .map(|(place, coverage)| HeatCell {
                place,
                name_en: "test".to_owned(),
                name_zh: "测试".to_owned(),
                lat: 0.0,
                lon: 0.0,
                heat: 1.0,
                raw_score: coverage as f32,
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
                baseline: CellBaseline::empty(),
                degenerate_components: Vec::new(),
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

        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let baseline = baseline_from_store(&store, &current, &config).expect("装配基线");
        let stats = baseline.get(&present).expect("已出现地点有统计");
        assert_eq!(stats.samples, 2);
        assert_eq!(stats.mean_coverage, 2.5);
        assert_eq!(stats.std_coverage, 2.5);
        assert_eq!(stats.zero_windows, 1);
        assert_eq!(baseline.window_samples, 2);
        assert_eq!(baseline.requested_windows, 28);
        assert_eq!(baseline.previous_ranking, vec![present]);

        let never_seen = baseline
            .stat(&place(3))
            .expect("连续历史中的新地点按全零处理");
        assert_eq!(never_seen.samples, 2);
        assert_eq!(never_seen.zero_windows, 2);
        assert_eq!(never_seen.mean_coverage, 0.0);
        assert_eq!(never_seen.std_coverage, 0.0);
        assert!(never_seen.never_seen());
    }

    #[test]
    fn old_algo_snapshot_cannot_enter_the_baseline() {
        let dir = std::env::temp_dir().join(format!(
            "pinfall-baseline-old-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("系统时间")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let db = dir.join("pinfall.sqlite");
        let store = Store::open(&db).expect("打开存储");
        let current = Window::ending_at(
            Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
                .single()
                .expect("固定时刻"),
            Granularity::Day,
        )
        .expect("固定窗口");
        save_field(&store, &current.previous(), vec![(place(1), 5)]);
        drop(store);

        // 模拟 M2.1 旧库：快照行还是三段算法版本。
        {
            let conn = rusqlite::Connection::open(&db).expect("直连数据库");
            conn.execute(
                "UPDATE snapshots SET algo_version = 'heat-0.3.0+geo-0.2.0+kw-0.2.0'",
                [],
            )
            .expect("写入旧算法版本");
        }

        let store = Store::open(&db).expect("重新打开");
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let error =
            baseline_from_store(&store, &current, &config).expect_err("旧算法版本不得进入基线");
        assert!(
            matches!(
                error,
                PipelineError::Store(StoreError::AlgoVersionMismatch { .. })
            ),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_history_is_an_empty_baseline_not_an_error() {
        let store = Store::open_in_memory().expect("内存库");
        let current = Window::ending_at(
            Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
                .single()
                .expect("固定时刻"),
            Granularity::Week,
        )
        .expect("固定窗口");
        let config = HeatConfig::load_embedded().expect("内嵌配置合法");
        let baseline = baseline_from_store(&store, &current, &config).expect("空基线合法");
        assert_eq!(baseline.window_samples, 0);
        assert_eq!(
            baseline.requested_windows,
            config.baseline_windows_for(Granularity::Week)
        );
        assert!(baseline.per_place.is_empty());
    }
}
