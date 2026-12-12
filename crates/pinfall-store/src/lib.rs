//! Pinfall 存储层：SQLite 表结构、快照原子写入与查询（Session S8）。
//!
//! 契约见 `docs/contracts.md`。本 crate 只做持久化与查询：
//!
//! - schema 通过 `schema_migrations` 表显式升版本，禁止隐式 ALTER；
//! - 快照同时写入 SQLite 与磁盘 canonical JSON，磁盘使用临时文件 + rename；
//! - 镜像恢复意图在 rename 前持久化，可写打开时按 SQLite canonical 状态幂等对账；
//! - 读取时重新序列化并比对 canonical 文本与摘要，任何不一致都明确报错；
//! - `HeatFieldSource` 的实现会校验算法版本与配置指纹，杜绝过期数据静默进入 UI；
//! - 本层不实现热度/关键词统计，统计结果由 `pinfall-pipeline` 写入。

mod atomic;
mod error;
mod migrations;
mod model;
mod store;

pub use error::{StoreError, StoreResult};
pub use migrations::LATEST_SCHEMA_VERSION;
pub use model::{
    DocumentInput, PlaceDelta, PlaceHistoryPoint, RunCounts, RunKind, RunRecord, RunStatus,
    SnapshotMeta, SourceContribution, SourceCount, StoredDocument, StoredSnapshot, WindowDiff,
};
#[cfg(debug_assertions)]
#[doc(hidden)]
pub use store::set_after_mirror_hook_for_test;
pub use store::{Store, StoreSettings, clear_read_only_copies, default_snapshot_dir};
