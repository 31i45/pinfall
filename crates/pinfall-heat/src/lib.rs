//! Pinfall 热度引擎（Session S4）：可解释、可复现的空间热度与状态判定。
//!
//! # 输入与输出
//!
//! 输入是 [`HeatInput`]（窗口、已锚定文档、同窗口关键词、同粒度基线），输出是契约层
//! 定义的 [`HeatField`]（schema v3）。引擎是纯计算：不触达文件系统、网络或 UI，
//! `generated_at` 固定取窗口右边界，`algo_version` 取当前四层版本组合。
//!
//! # 五项分项
//!
//! - `coverage`：报道数，窗口内 min-max 归一化；
//! - `sources`：独立发布者数（`PublisherId` 去重，legacy 文档回退 URL host）的窗口内 min-max；
//! - `velocity`：相对同粒度基线的 z-score，用配置中的
//!   `[fade_z, erupt_z]` 映射到 `[0,1]`；
//! - `recency`：半衰期为窗口长度 × `half_life_ratio` 的指数衰减均值；
//! - `concentration`：地点内 Top1 关键词词频占比；无关键词时退化为发布者集中度。
//!
//! 每项都保留原始量（`coverage_raw`、`sources_raw`、`velocity_z`、
//! `concentration_raw`），权重全部来自 [`HeatConfig`]。
//!
//! # 融合与状态
//!
//! `score = Σ weight_i × component_i`，再按配置的归一化类型（`minmax`/`rank`/`log`）
//! 得到 `heat`；`raw_score` 按 `doc_count` 落地，跨窗口可比。状态机规则见 `state.rs`
//! 模块文档；`Migrated` 通过当前窗口 top-k 与输入携带的真实上一窗口排名对比判定，
//! 不再用整段基线均值近似。证据不足由 `HeatCell.baseline.state_basis` 显式表达。
//!
//! # 确定性
//!
//! 所有聚合使用 `BTreeMap`/已排序 `Vec`，`HashMap` 迭代序不参与输出；浮点写入前
//! 统一量化到 4 位小数。因此同一输入重复计算得到字节级一致的 canonical JSON。
//!
//! # 示例
//!
//! ```
//! use pinfall_heat::{LinearHeatEngine, explain, scenarios};
//! use pinfall_types::{HeatEngine, PlaceId, CityId};
//!
//! let input = scenarios::erupting();
//! let config = scenarios::config();
//! let field = LinearHeatEngine.compute(&input, &config).expect("场景合法");
//! let tokyo = PlaceId::City(CityId::new(1_850_147).expect("固定城市"));
//! let text = explain(&field, &config, &tokyo).expect("东京在场").to_string();
//! assert!(text.contains("Tokyo"));
//! ```

mod engine;
mod explain;
pub mod scenarios;
mod state;

pub use engine::{LinearHeatEngine, TOP_KEYWORDS_PER_CELL, compute};
pub use explain::{
    Component, ComponentContribution, HeatExplanation, explain, state_label, trend_label,
};
pub use scenarios::{config, erupting, migration, steady};
