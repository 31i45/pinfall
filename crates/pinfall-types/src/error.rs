//! 契约层统一错误类型。
//!
//! 库层只暴露具体错误，禁止用宽泛的兜底错误掩盖失败；调用方必须显式处理。

use chrono::{DateTime, Utc};

/// Pinfall 契约层错误集合。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("无效时间窗口：start {start} 不早于 end {end}")]
    InvalidWindow {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },

    #[error("无效标识 {kind}：{value:?}")]
    InvalidId { kind: &'static str, value: String },

    #[error("不支持的 schema 版本 {found}（本实现支持 {supported}）")]
    UnsupportedSchema { found: u16, supported: u16 },

    #[error("字段 {field} 含非有限值")]
    NonFinite { field: &'static str },

    #[error("字段 {field} 超出范围 [{min}, {max}]：{value}")]
    OutOfRange {
        field: &'static str,
        value: f32,
        min: f32,
        max: f32,
    },

    #[error("排序不符合确定性规范：{0}")]
    NotCanonical(&'static str),

    #[error("浮点未量化到 4 位小数：{0}")]
    NotQuantized(String),

    #[error("索引越界：{0}")]
    IndexOutOfRange(&'static str),

    #[error("点阵资产损坏：{0}")]
    GridCorrupt(&'static str),

    #[error("资产版本不支持：{found}（支持 {supported}）")]
    UnsupportedAssetVersion { found: u16, supported: u16 },

    #[error("配置无效：{0}")]
    InvalidConfig(String),

    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("时间解析错误：{0}")]
    Time(#[from] chrono::ParseError),
}

/// 契约层结果类型。
pub type Result<T> = std::result::Result<T, Error>;
