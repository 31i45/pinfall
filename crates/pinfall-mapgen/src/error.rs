//! 生成器错误集合。
//!
//! 所有失败都显式返回：数据源指纹不符、GeoJSON 结构异常、契约校验失败、
//! 参数非法都不得静默降级。

/// 生成器错误。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("点阵契约错误：{0}")]
    Types(#[from] pinfall_types::error::Error),

    #[error("数据源错误：{0}")]
    Source(String),

    #[error("参数无效：{0}")]
    InvalidArgument(String),

    #[error("PNG 编码错误：{0}")]
    Png(String),

    #[error("校验失败：\n   - {}", .0.join("\n   - "))]
    Verify(Vec<String>),
}

/// 生成器结果类型。
pub type Result<T> = std::result::Result<T, Error>;

impl From<png::EncodingError> for Error {
    fn from(error: png::EncodingError) -> Self {
        match error {
            png::EncodingError::IoError(error) => Self::Io(error),
            other => Self::Png(other.to_string()),
        }
    }
}
