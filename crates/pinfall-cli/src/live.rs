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

/// 桌面默认采集配置：只用可达 RSS，10 秒超时且不重试，避免启动被 GDELT 全天批次拖住。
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
        .with_heat_engine(LinearHeatEngine);
    for source in collector.sources() {
        pipeline = pipeline.with_shared_source(source.clone());
    }
    if preset == SourcePreset::App {
        pipeline = pipeline.with_partial_sources(true);
    }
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
        assert!(config.timeout_secs <= 15);
        assert!(
            config
                .enabled_sources()
                .all(|source| matches!(source, pinfall_ingest::SourceConfig::Rss { .. })),
            "桌面默认只使用 RSS，避免 GDELT 全天批次拖慢启动"
        );
    }
}
