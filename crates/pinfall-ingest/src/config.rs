//! 采集配置：JSON 配置文件（`sources.json`）。
//!
//! 计划原稿写的是 `sources.toml`，但工作区契约只声明了 `serde_json`、没有 `toml`
//! 依赖，且禁止新增依赖，因此配置格式改为 JSON；字段语义与计划一致。

use std::collections::BTreeSet;
use std::path::Path;

use pinfall_types::{Lang, SourceId};
use serde::{Deserialize, Serialize};

use crate::error::{IngestError, Result};

/// 配置 schema 版本；不是 1 一律拒绝。
pub const CONFIG_VERSION: u16 = 1;

fn default_timeout_secs() -> u64 {
    30
}

fn default_true() -> bool {
    true
}

/// 默认并发路数：1 表示严格串行（库的默认语义不变）。
fn default_concurrency() -> usize {
    1
}

/// 默认不设全局截止时间（0 = 无截止）。
fn default_deadline_secs() -> u64 {
    0
}

/// 限速配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimitConfig {
    /// 每域名 QPS。
    pub per_domain_qps: f64,
    /// 全局 QPS。
    pub global_qps: f64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            per_domain_qps: 0.5,
            global_qps: 2.0,
        }
    }
}

/// 采集规模限制。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitsConfig {
    /// 每个来源最多保留多少条原始条目（硬上限）。
    ///
    /// 超出时按订阅源顺序截断并打 WARN，不报错、不静默：
    /// `xinhua.zh` 实测约 300 条，默认 200 会丢掉最旧的约 100 条，属于配置决策而非解析失败。
    pub max_items_per_source: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_items_per_source: 200,
        }
    }
}

/// 单个来源的配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceConfig {
    /// RSS / Atom 订阅源。
    Rss {
        /// 来源标识（小写 slug）。
        id: String,
        /// 订阅地址。
        url: String,
        /// 来源侧语言提示。
        #[serde(default)]
        lang_hint: Option<Lang>,
        /// 是否启用。
        #[serde(default = "default_true")]
        enabled: bool,
    },
    /// GDELT GKG 导出（裸 CSV 或 zip）。
    GdeltGkg {
        /// 来源标识（小写 slug）。
        id: String,
        /// 导出地址。
        url: String,
        /// 是否启用。
        #[serde(default = "default_true")]
        enabled: bool,
    },
}

impl SourceConfig {
    /// 来源标识字符串。
    pub fn id(&self) -> &str {
        match self {
            Self::Rss { id, .. } => id,
            Self::GdeltGkg { id, .. } => id,
        }
    }

    /// 抓取地址。
    pub fn endpoint(&self) -> &str {
        match self {
            Self::Rss { url, .. } => url,
            Self::GdeltGkg { url, .. } => url,
        }
    }

    /// 是否启用。
    pub fn is_enabled(&self) -> bool {
        match self {
            Self::Rss { enabled, .. } => *enabled,
            Self::GdeltGkg { enabled, .. } => *enabled,
        }
    }
}

/// 采集层配置根对象。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestConfig {
    /// 版本，必须等于 [`CONFIG_VERSION`]。
    pub version: u16,
    /// 请求 `User-Agent`，必须能表明身份。
    pub user_agent: String,
    /// 单次请求整体超时（秒）。
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// 瞬时失败是否重试一次。
    #[serde(default = "default_true")]
    pub retry_once: bool,
    /// 采集并发路数：同时进行的来源抓取数，1 表示严格串行。
    ///
    /// 进配置而不是写死在界面里：桌面预设 4 路、完整预设 8 路，
    /// 两者的差别由配置文件表达，代码只负责按值执行。
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// 采集全局截止时间（秒），0 表示不设截止。
    ///
    /// 到点后未完成的来源按超时/取消记录，已完成的来源照常参与构建。
    #[serde(default = "default_deadline_secs")]
    pub deadline_secs: u64,
    /// 限速参数。
    #[serde(default)]
    pub rate_limit: RateLimitConfig,
    /// 规模限制。
    #[serde(default)]
    pub limits: LimitsConfig,
    /// 来源清单。
    pub sources: Vec<SourceConfig>,
}

impl IngestConfig {
    /// 从文件读取并校验。
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Self::from_json(&raw)
    }

    /// 从 JSON 文本解析并校验。
    pub fn from_json(raw: &str) -> Result<Self> {
        let config: Self = serde_json::from_str(raw)?;
        config.validate()?;
        Ok(config)
    }

    /// 结构校验：版本、身份、限速、来源标识与地址全部逐项检查。
    pub fn validate(&self) -> Result<()> {
        if self.version != CONFIG_VERSION {
            return Err(IngestError::Config(format!(
                "版本必须是 {CONFIG_VERSION}，实际为 {}",
                self.version
            )));
        }
        if self.user_agent.trim().is_empty() {
            return Err(IngestError::Config("user_agent 不能为空".to_owned()));
        }
        // 实测：GDELT 的 WAF 对含 `example.invalid` 的 UA 直接返回 404，
        // 同一个地址换正常 UA 才是 200。占位域名会让线上采集静默变成“批次不存在”。
        if self
            .user_agent
            .to_ascii_lowercase()
            .contains("example.invalid")
        {
            return Err(IngestError::Config(
                "user_agent 不能使用 example.invalid 占位域名：GDELT 会直接返回 404，请填真实联系方式或项目主页"
                    .to_owned(),
            ));
        }
        if self.timeout_secs == 0 {
            return Err(IngestError::Config("timeout_secs 必须大于 0".to_owned()));
        }
        if self.concurrency == 0 {
            return Err(IngestError::Config(
                "concurrency 必须大于 0（1 表示严格串行）".to_owned(),
            ));
        }
        if self.deadline_secs != 0 && self.deadline_secs < self.timeout_secs {
            return Err(IngestError::Config(format!(
                "deadline_secs（{}）不能小于 timeout_secs（{}），否则每个来源都必然被截断",
                self.deadline_secs, self.timeout_secs
            )));
        }
        for (name, value) in [
            ("rate_limit.per_domain_qps", self.rate_limit.per_domain_qps),
            ("rate_limit.global_qps", self.rate_limit.global_qps),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(IngestError::Config(format!(
                    "{name} 必须是有限正数，实际为 {value}"
                )));
            }
        }
        if self.limits.max_items_per_source == 0 {
            return Err(IngestError::Config(
                "limits.max_items_per_source 必须大于 0".to_owned(),
            ));
        }
        if self.sources.is_empty() {
            return Err(IngestError::Config("sources 不能为空".to_owned()));
        }

        let mut seen: BTreeSet<String> = BTreeSet::new();
        for source in &self.sources {
            SourceId::new(source.id())?;
            if !seen.insert(source.id().to_owned()) {
                return Err(IngestError::Config(format!(
                    "来源标识重复：{}",
                    source.id()
                )));
            }
            let parsed =
                url::Url::parse(source.endpoint()).map_err(|_| IngestError::InvalidUrl {
                    raw: source.endpoint().to_owned(),
                    reason: "来源地址无法解析",
                })?;
            if parsed.scheme() != "https" || parsed.host_str().is_none() {
                return Err(IngestError::InvalidUrl {
                    raw: source.endpoint().to_owned(),
                    reason: "来源地址必须是带主机名的绝对 HTTPS URL",
                });
            }
        }
        Ok(())
    }

    /// 已启用的来源。
    pub fn enabled_sources(&self) -> impl Iterator<Item = &SourceConfig> {
        self.sources.iter().filter(|source| source.is_enabled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"{
        "version": 1,
        "user_agent": "Pinfall/0.1 (contact: maintainer@pinfall.tools)",
        "sources": [
            {"kind": "rss", "id": "example.rss", "url": "https://example.com/rss", "lang_hint": "en"},
            {"kind": "gdelt_gkg", "id": "gdelt.gkg", "url": "https://data.example/gkg.csv.zip", "enabled": false}
        ]
    }"#;

    #[test]
    fn rejects_placeholder_user_agent() {
        let raw = MINIMAL.replace("maintainer@pinfall.tools", "pinfall.example.invalid");
        let err = IngestConfig::from_json(&raw).expect_err("占位域名必须被拒绝");
        assert!(err.to_string().contains("example.invalid"), "{err}");
    }

    #[test]
    fn parses_and_applies_defaults() {
        let config = IngestConfig::from_json(MINIMAL).expect("合法配置");
        assert_eq!(config.timeout_secs, 30);
        assert!(config.retry_once);
        assert_eq!(config.limits.max_items_per_source, 200);
        assert_eq!(config.enabled_sources().count(), 1);
        assert_eq!(config.concurrency, 1, "未声明并发度时必须是严格串行");
        assert_eq!(config.deadline_secs, 0, "未声明截止时间时不能设截止");
    }

    #[test]
    fn parses_concurrency_and_deadline() {
        let raw = MINIMAL.replace(
            "\"version\": 1",
            "\"version\": 1,\n \"concurrency\": 4,\n \"deadline_secs\": 45",
        );
        let config = IngestConfig::from_json(&raw).expect("合法配置");
        assert_eq!(config.concurrency, 4);
        assert_eq!(config.deadline_secs, 45);
    }

    #[test]
    fn rejects_zero_concurrency_and_deadline_shorter_than_timeout() {
        let zero = MINIMAL.replace("\"version\": 1", "\"version\": 1,\n \"concurrency\": 0");
        let err = IngestConfig::from_json(&zero).expect_err("并发度不能为 0");
        assert!(err.to_string().contains("concurrency"), "{err}");

        let short = MINIMAL.replace(
            "\"version\": 1",
            "\"version\": 1,\n \"timeout_secs\": 10,\n \"deadline_secs\": 5",
        );
        let err = IngestConfig::from_json(&short).expect_err("截止时间不能短于单源超时");
        assert!(err.to_string().contains("deadline_secs"), "{err}");
    }

    #[test]
    fn rejects_wrong_version() {
        let raw = MINIMAL.replace("\"version\": 1", "\"version\": 2");
        let err = IngestConfig::from_json(&raw).expect_err("版本不符");
        assert!(err.to_string().contains("版本必须是 1"), "{err}");
    }

    #[test]
    fn rejects_duplicate_ids_and_bad_urls() {
        let duplicate = r#"{"version":1,"user_agent":"ua","sources":[
            {"kind":"rss","id":"a","url":"https://example.com/1"},
            {"kind":"rss","id":"a","url":"https://example.com/2"}]}"#;
        assert!(IngestConfig::from_json(duplicate).is_err());

        let bad_url = r#"{"version":1,"user_agent":"ua","sources":[
            {"kind":"rss","id":"a","url":"ftp://example.com/1"}]}"#;
        assert!(IngestConfig::from_json(bad_url).is_err());

        let bad_id = r#"{"version":1,"user_agent":"ua","sources":[
            {"kind":"rss","id":"BAD","url":"https://example.com/1"}]}"#;
        assert!(IngestConfig::from_json(bad_id).is_err());
    }

    #[test]
    fn rejects_plain_http_sources() {
        let raw = MINIMAL.replace("https://example.com/rss", "http://example.com/rss");
        let err = IngestConfig::from_json(&raw).expect_err("明文 HTTP 必须被拒绝");
        assert!(err.to_string().to_lowercase().contains("https"), "{err}");
    }

    #[test]
    fn rejects_empty_sources_and_zero_rates() {
        assert!(
            IngestConfig::from_json(r#"{"version":1,"user_agent":"ua","sources":[]}"#).is_err()
        );
        let zero = MINIMAL.replace(
            "\"version\": 1",
            "\"version\": 1,\n \"rate_limit\": {\"per_domain_qps\": 0.0, \"global_qps\": 1.0}",
        );
        assert!(IngestConfig::from_json(&zero).is_err());
    }
}
