//! 采集层错误：所有失败都必须显式向上抛，不做静默降级或假数据兜底。

use std::time::Duration;

/// 采集层错误集合。
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("HTTP 请求失败：{url}：{source}")]
    Http {
        url: String,
        #[source]
        source: Box<ureq::Error>,
    },

    #[error("HTTP 状态异常：{url} 返回 {status}")]
    HttpStatus { url: String, status: u16 },

    #[error("URL 无效：{raw:?}（{reason}）")]
    InvalidUrl { raw: String, reason: &'static str },

    #[error("订阅源解析失败：{url}：{message}")]
    Feed { url: String, message: String },

    #[error("GDELT GKG 解析失败：{0}")]
    Gkg(String),

    #[error("ZIP 解压失败：{0}")]
    Zip(String),

    #[error("CSV 解析失败：{0}")]
    Csv(String),

    #[error("配置无效：{0}")]
    Config(String),

    #[error("回放夹具缺少 URL：{0}")]
    MissingReplay(String),

    #[error("条目缺少 {field}：{context}")]
    MissingField {
        field: &'static str,
        context: String,
    },

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("契约层错误：{0}")]
    Contract(#[from] pinfall_types::Error),
}

impl IngestError {
    /// 单次重试的退避时长；`UreqTransport` 只重试一次。
    pub const RETRY_BACKOFF: Duration = Duration::from_millis(500);

    /// 是否属于「一次性可恢复」失败：只有超时、连接中断、429 与 5xx 才重试。
    pub(crate) fn is_retryable(&self) -> bool {
        match self {
            Self::HttpStatus { status, .. } => *status == 429 || *status >= 500,
            Self::Http { source, .. } => matches!(
                **source,
                ureq::Error::Timeout(_)
                    | ureq::Error::Io(_)
                    | ureq::Error::ConnectionFailed
                    | ureq::Error::BodyStalled
                    | ureq::Error::HostNotFound
            ),
            _ => false,
        }
    }

    /// 映射为契约层错误。
    ///
    /// 契约层 `Error` 目前没有网络/解析变体（S0 冻结），因此保留原始文本后
    /// 通过 `Error::Io` 承载；调用方若需要结构化错误，请使用本 crate 的
    /// `*_raw`/`fetch_batch` 接口直接拿到 [`IngestError`]。
    pub fn to_contract_error(&self) -> pinfall_types::Error {
        pinfall_types::Error::Io(std::io::Error::other(self.to_string()))
    }
}

/// 采集层结果类型。
pub type Result<T> = std::result::Result<T, IngestError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_only_for_transient_failures() {
        assert!(
            IngestError::HttpStatus {
                url: "https://example.com".to_owned(),
                status: 503,
            }
            .is_retryable()
        );
        assert!(
            IngestError::HttpStatus {
                url: "https://example.com".to_owned(),
                status: 429,
            }
            .is_retryable()
        );
        assert!(
            !IngestError::HttpStatus {
                url: "https://example.com".to_owned(),
                status: 404,
            }
            .is_retryable()
        );
        assert!(!IngestError::Gkg("坏记录".to_owned()).is_retryable());
    }

    #[test]
    fn contract_error_keeps_message() {
        let err = IngestError::InvalidUrl {
            raw: "ftp://example.com/a".to_owned(),
            reason: "只接受 http/https",
        };
        let mapped = err.to_contract_error();
        assert!(
            mapped.to_string().contains("ftp://example.com/a"),
            "{mapped}"
        );
    }
}
