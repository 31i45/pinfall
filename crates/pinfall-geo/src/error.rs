//! 地理层错误。

/// 地理层结果类型。
pub type GeoResult<T> = std::result::Result<T, GeoError>;

/// 地理层错误：地名库损坏、预处理失败或 IO 问题都显式返回。
#[derive(Debug, thiserror::Error)]
pub enum GeoError {
    /// 地名库资产不合法。
    #[error("地名库资产无效：{0}")]
    Asset(String),

    /// 预处理输入缺失或格式错误。
    #[error("地理数据预处理失败：{0}")]
    Prep(String),

    /// IO 失败。
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    /// postcard 编解码失败。
    #[error("地名库编解码错误：{0}")]
    Codec(#[from] postcard::Error),

    /// JSON 解析失败。
    #[error("JSON 解析错误：{0}")]
    Json(#[from] serde_json::Error),

    /// ZIP 读取失败。
    #[error("ZIP 读取错误：{0}")]
    Zip(#[from] zip::result::ZipError),
}
