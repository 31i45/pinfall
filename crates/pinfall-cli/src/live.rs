//! 线上流水线装配：把 S1–S4 的真实实现注入 [`Pipeline`]。
//!
//! 只有 `collect`/`build` 的 `--live` 会走到这里：来源与限速来自 S1 的 JSON
//! 配置（见 `docs/sources.md`），锚定、关键词、热度分别取 S2/S3/S4 的默认实现。
//! 任一阶段缺失都会由 `Pipeline::ensure_ready` 明确报错，不做兜底。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pinfall_geo::GazetteerAnchorer;
use pinfall_heat::LinearHeatEngine;
use pinfall_ingest::{Collector, IngestConfig, UreqTransport, normalize_item};
use pinfall_keywords::Extractor;
use pinfall_pipeline::Pipeline;

use crate::{CliError, SourcePreset};

/// 完整采集配置：编译期内嵌，与 S1 文档一致的全量示例。
const DEFAULT_SOURCES: &str = include_str!("../../../fixtures/ingest/sources.example.json");

/// 桌面默认采集配置：只用可达 RSS，5 秒超时且不重试，避免启动被 GDELT 全天批次拖住。
///
/// 8 个源 × 5 秒 + 全局 4 QPS 排队（7 × 250ms）≈ 42 秒，必须压在桌面 45 秒刷新预算内。
const APP_SOURCES: &str = include_str!("../../../fixtures/ingest/sources.app.json");

/// 从采集配置装配一条完整的线上流水线。
///
/// 优先级：显式 `sources` 文件 > `PINFALL_SOURCES` > `preset` 内嵌清单。
pub fn pipeline(sources: Option<&Path>, preset: SourcePreset) -> Result<Pipeline, CliError> {
    let (config, origin) = load_config(sources, preset)?;
    let transport = Arc::new(UreqTransport::new(
        &config.user_agent,
        Duration::from_secs(config.timeout_secs),
        config.retry_once,
    )?);
    let collector = Collector::from_config(&config, transport)?;
    if collector.sources().is_empty() {
        return Err(CliError::Usage(format!("采集配置 {origin} 没有启用的来源")));
    }

    let mut pipeline = Pipeline::new()
        .with_normalizer(|item: &pinfall_types::RawItem| {
            normalize_item(item.clone(), None).map_err(|err| err.to_contract_error())
        })
        .with_anchorer(GazetteerAnchorer::load_embedded()?)
        .with_keyword_extractor(Extractor::with_embedded_config()?)
        .with_heat_engine(LinearHeatEngine)
        // M6.2：并发度与全局截止时间都来自采集配置，代码里不写死。
        .with_concurrency(config.concurrency)
        .with_collect_deadline(
            (config.deadline_secs > 0).then(|| Duration::from_secs(config.deadline_secs)),
        );

    for source in collector.sources() {
        pipeline = pipeline.with_shared_source(source.clone());
    }
    // M6.1：完整清单与桌面清单都允许单源失败，避免一个不可达来源整批中止；
    // 全部来源都失败时 `collect_with` 仍返回第一个错误，不会静默产出空快照。
    pipeline = pipeline.with_partial_sources(true);
    Ok(pipeline)
}

fn load_config(
    sources: Option<&Path>,
    preset: SourcePreset,
) -> Result<(IngestConfig, String), CliError> {
    let path = if let Some(path) = sources {
        Some(path.to_path_buf())
    } else {
        std::env::var_os("PINFALL_SOURCES").map(PathBuf::from)
    };
    if let Some(path) = path {
        let config = IngestConfig::load(&path)?;
        return Ok((config, path.display().to_string()));
    }
    match preset {
        SourcePreset::Full => Ok((
            IngestConfig::from_json(DEFAULT_SOURCES)?,
            "内置完整配置".to_owned(),
        )),
        SourcePreset::App => Ok((
            IngestConfig::from_json(APP_SOURCES)?,
            "内置桌面配置".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_default_sources_are_valid() {
        let config = IngestConfig::from_json(DEFAULT_SOURCES).expect("内嵌默认采集配置必须可解析");
        assert!(config.enabled_sources().next().is_some());
    }

    #[test]
    fn embedded_app_sources_are_fast_rss_only() {
        let config = IngestConfig::from_json(APP_SOURCES).expect("内嵌桌面配置必须可解析");
        assert!(config.enabled_sources().next().is_some());
        assert!(!config.retry_once, "桌面默认不应重试不可达来源");
        assert_eq!(
            config.timeout_secs, 5,
            "8 个源 × 5 秒必须压在桌面 45 秒刷新预算内"
        );
        assert_eq!(config.concurrency, 4, "桌面预设 4 路并发");
        assert_eq!(config.deadline_secs, 45, "桌面预设 45 秒全局截止");
        assert!(
            config
                .enabled_sources()
                .all(|source| matches!(source, pinfall_ingest::SourceConfig::Rss { .. })),
            "桌面默认只使用 RSS，避免 GDELT 全天批次拖慢启动"
        );
        assert_eq!(config.enabled_sources().count(), 8, "桌面默认覆盖 8 个源");
        let ids = config
            .enabled_sources()
            .map(|source| source.id())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "people.world",
                "chinanews.scroll",
                "xinhua.world",
                "npr.world",
                "france24.world",
                "unnews.all",
                "yonhap.en",
                "sbs.news",
            ]
        );
    }

    #[test]
    fn embedded_full_sources_keep_important_unreachable_feeds_and_gdelt() {
        let config = IngestConfig::from_json(DEFAULT_SOURCES).expect("内嵌完整采集配置必须可解析");
        assert!(!config.retry_once, "完整清单也不重试");
        assert_eq!(config.timeout_secs, 10, "完整清单用 10 秒超时");
        assert_eq!(config.concurrency, 8, "完整清单 8 路并发");
        assert_eq!(config.deadline_secs, 600, "完整清单给 GDELT 留足 10 分钟");
        assert_eq!(
            config.enabled_sources().count(),
            20,
            "完整清单共 20 个源（19 RSS + GDELT）"
        );
        let ids = config
            .enabled_sources()
            .map(|source| source.id())
            .collect::<Vec<_>>();
        for retained in ["bbc.world", "guardian.world", "aljazeera.all"] {
            assert!(
                ids.contains(&retained),
                "{retained} 是重要来源，当前环境不可达不能作为移除理由"
            );
        }
        for added in [
            "thenational.all",
            "africanews.all",
            "globalnews.world",
            "euobserver.all",
            "japantoday.all",
            "arstechnica.all",
            "who.news",
            "thelocal.de",
        ] {
            assert!(ids.contains(&added), "完整清单缺少本轮新增来源 {added}");
        }
        assert!(ids.contains(&"gdelt.gkg"), "完整清单必须保留 GDELT GKG");
        assert_eq!(
            config
                .enabled_sources()
                .filter(|source| matches!(source, pinfall_ingest::SourceConfig::GdeltGkg { .. }))
                .count(),
            1,
            "完整清单只保留一个 GDELT 源"
        );
    }
}
