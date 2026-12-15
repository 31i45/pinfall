//! Pinfall 契约层（schema v3）：领域类型、确定性规则与流水线接口。
//!
//! 本 crate 是全部子项目的公共前提，被 S0 冻结：
//!
//! - 只承载数据结构、规范与 trait，不含采集、统计、渲染或 IO 逻辑；
//! - `HeatField` 是流水线的唯一标准输出，UI 不在渲染期做统计；
//! - 所有数值一律量化到 4 位小数，集合输出必须按规范排序，保证字节级可复现；
//! - 契约细节见仓库 `docs/contracts.md`，修改必须走 S0 的契约变更流程。

pub mod algo;
pub mod canonical;
pub mod config;
pub mod coverage;
pub mod error;
pub mod grid;
pub mod heat;
pub mod ids;
pub mod item;
pub mod keyword;
pub mod lang;
pub mod text;
pub mod time;
pub mod traits;

pub use algo::{AlgoVersion, GEO_VERSION, HEAT_VERSION, KEYWORD_VERSION, SOURCE_VERSION};
pub use canonical::{
    assert_canonical, canonical_digest, is_quantized, round4, serde_f32_4dp, to_canonical_json,
    to_canonical_json_pretty,
};
pub use config::{
    CONFIG_SCHEMA, GranularityWindows, HeatConfig, HeatWeights, KeywordConfig, NormalizationConfig,
    StateThresholds,
};
pub use coverage::{GDELT_BATCH_MINUTES, GDELT_SOURCE_PREFIX, WindowCoverage};
pub use error::{Error, Result};
pub use grid::{
    COUNTRY_BASE, CellKind, GRID_VERSION, GridAsset, GridLevel, GridLevelMeta, GridMeta,
    LAND_NO_COUNTRY, MAGIC, Projection, SEA,
};
pub use heat::{
    Baseline, Breakdown, CellBaseline, ComponentKey, HeatCell, HeatField, HeatInput, HotState,
    Normalization, PlaceBaseline, Provenance, ProvenanceInput, SCHEMA_VERSION, StateBasis,
    TimeQualityDistribution, Trend, cmp_cells, cmp_keywords, quantize, sort_cells, sort_keywords,
};
pub use ids::{CityId, CountryCode, DocId, PlaceId, PublisherId, SourceId};
pub use item::{
    AnchorMethod, AnchoredDocument, Deduper, GeoHint, NormalizedDocument, PlaceMention, RawItem,
    TimeQuality, title_fingerprint,
};
pub use keyword::{KeywordSet, KeywordSummary};
pub use lang::Lang;
pub use text::{collapse_whitespace, nfc, normalize_title};
pub use time::{Granularity, Window};
pub use traits::{HeatEngine, HeatFieldSource, KeywordExtractor, PlaceAnchorer, Source};
