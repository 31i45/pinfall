//! Pinfall 流水线编排：采集→锚定→关键词→热度→快照（Session S8）。
//!
//! 契约见 `docs/contracts.md`。本 crate 只握 trait：
//!
//! - 每个阶段都可以单独执行（`collect`/`normalize`/`anchor`/`keywords`/`heat`），便于调试；
//! - 全量构建（`build`）按固定顺序执行，空输入也会走完关键词与热度阶段；
//! - 缺任一阶段实现时返回 `MissingStage`，绝不空跑；
//! - 离线夹具（[`Cassette`]）只回放 S1–S4 已录制的确定性输出，用于无网络验收。

mod baseline;
mod cassette;
mod error;
mod pipeline;

pub use baseline::baseline_from_store;
pub use cassette::{Cassette, NormalizationRecord};
pub use error::{CassetteError, PipelineError, PipelineResult, Stage};
pub use pipeline::{
    BuildDocument, BuildOutput, CollectOutput, Normalize, Pipeline, SourceOutcome, SourceStatus,
};
