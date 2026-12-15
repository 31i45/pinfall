//! 存储层错误：所有失败都必须显式暴露，禁止静默降级或伪造数据。

use pinfall_types::Error as ContractError;

/// 存储层错误集合。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("数据库 schema 版本 {found} 与本实现要求的 {supported} 不一致")]
    UnsupportedSchema { found: u32, supported: u32 },

    #[error("数据库路径无效：{0}")]
    InvalidDatabasePath(String),

    #[error("数据库迁移失败：{0}")]
    Migration(String),

    #[error("快照不存在：{0}")]
    SnapshotMissing(String),

    #[error("快照算法版本不符：存储 {stored}，期望 {expected}")]
    AlgoVersionMismatch { stored: String, expected: String },

    #[error("快照配置指纹不符：存储 {stored}，期望 {expected}")]
    ConfigHashMismatch { stored: String, expected: String },

    #[error("快照内容损坏：{0}")]
    SnapshotCorrupt(String),

    #[error("快照列与 JSON 不一致：{window} 的 {column} 列为 {stored}，JSON 为 {embedded}")]
    SnapshotColumnMismatch {
        window: String,
        column: &'static str,
        stored: String,
        embedded: String,
    },

    #[error("文档内容损坏：{0}")]
    DocumentCorrupt(String),

    #[error("数据库操作失败且 SQLite 回滚失败：操作错误：{commit}；回滚错误：{rollback}")]
    Rollback { commit: String, rollback: String },

    #[error("数据库操作失败且镜像恢复失败：操作错误：{commit}；恢复错误：{recovery}")]
    MirrorRecovery { commit: String, recovery: String },

    #[error(
        "数据库操作、SQLite 回滚与镜像恢复均失败：操作错误：{commit}；回滚错误：{rollback}；恢复错误：{recovery}"
    )]
    CommitRecovery {
        commit: String,
        rollback: String,
        recovery: String,
    },

    #[error("契约错误：{0}")]
    Contract(#[from] ContractError),

    #[error("数据库错误：{0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("时间解析错误：{0}")]
    Time(#[from] chrono::ParseError),

    #[error("存储锁已中毒：{0}")]
    Poisoned(&'static str),
}

/// 存储层结果类型。
pub type StoreResult<T> = std::result::Result<T, StoreError>;
