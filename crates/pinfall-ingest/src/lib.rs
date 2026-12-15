//! Pinfall 采集层（Session S1）：把公开新闻源变成可复现的去重文档流。
//!
//! 职责边界：只做「取回 → 规范化 → 去重」，不做地理锚定、关键词抽取与热度计算。
//!
//! 数据流：
//!
//! ```text
//! Source（RSS/Atom、GDELT GKG）
//!   → RawItem            原始 URL / 标题 / 摘要 / 时间 / publisher? / time_quality / geo_hints
//!   → NormalizedDocument canonical_url、DocId、发布者、NFC 标题、UTC 时间、time_quality、Lang
//! ```
//!
//! 身份约定：`DocId` 只由规范化 URL 决定；标题去重键是 `(PublisherId, 标题指纹)`，
//! 跨发布者保留同题通稿，同一发布者跨采集通道合并。
//! - 全同步实现，使用 `ureq`；不引入 async 运行时。
//! - 网络、解析、数据缺失一律返回 [`IngestError`]，不静默降级、不伪造数据。
//! - 测试默认走离线回放（[`StaticTransport`] + `fixtures/ingest/`）；
//!   真实网络只在 `#[ignore]` 的手工验收测试里出现。
//! - 配置格式为 JSON，格式与理由见 `docs/sources.md`。

pub mod collector;
pub mod config;
pub mod dedupe;
pub mod error;
pub mod gdelt;
pub mod html;
pub mod normalize;
pub mod rate_limit;
pub mod rss;
pub mod transport;
pub mod url_norm;

pub use collector::{Collected, Collector, SourceStats};
pub use config::{CONFIG_VERSION, IngestConfig, LimitsConfig, RateLimitConfig, SourceConfig};
pub use dedupe::{Deduper, title_fingerprint};
pub use error::{IngestError, Result};
pub use gdelt::{GdeltGkgSource, GkgBatch, GkgSkips};
pub use normalize::{detect_lang, normalize_item, normalize_text};
pub use rate_limit::RateLimiter;
pub use rss::RssSource;
pub use transport::{
    MAX_BODY_BYTES, StaticTransport, ThrottledTransport, Transport, UreqTransport,
};
pub use url_norm::canonicalize;
