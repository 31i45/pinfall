//! 流水线错误：缺少阶段、阶段失败、夹具不一致都必须显式暴露。

use pinfall_types::Error as ContractError;
use pinfall_types::Window;

/// 流水线阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// 采集。
    Source,
    /// 规范化。
    Normalize,
    /// 地点锚定。
    Anchor,
    /// 关键词抽取。
    Keyword,
    /// 热度计算。
    Heat,
}

impl Stage {
    /// 阶段名，用于错误与日志。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Normalize => "normalize",
            Self::Anchor => "anchor",
            Self::Keyword => "keyword",
            Self::Heat => "heat",
        }
    }
}

impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// 离线夹具错误。
#[derive(Debug, thiserror::Error)]
pub enum CassetteError {
    #[error("夹具 JSON 解析失败：{0}")]
    Json(#[from] serde_json::Error),

    #[error("夹具不一致：{0}")]
    Inconsistent(String),

    #[error("夹具窗口 {fixture} 与请求窗口 {requested} 不符")]
    WindowMismatch { fixture: String, requested: String },

    #[error("夹具不可用：{0}")]
    Unavailable(String),

    #[error("夹具窗口非法：{0}")]
    Contract(#[from] ContractError),
}

/// 流水线错误集合。
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("流水线缺少阶段实现：{stage}（拒绝空跑）")]
    MissingStage { stage: Stage },

    #[error("阶段 {stage} 失败：{source}")]
    Stage {
        stage: Stage,
        #[source]
        source: ContractError,
    },

    #[error("采集源 {expected} 返回了来源为 {actual} 的条目")]
    SourceMismatch { expected: String, actual: String },

    #[error(
        "采集层没有任何来源在截止时间前完成：共 {total} 个来源，超时 {timed_out}，取消 {cancelled}"
    )]
    NoSourceCompleted {
        /// 配置里的来源总数。
        total: usize,
        /// 截止时仍在请求中的来源数。
        timed_out: usize,
        /// 截止到点后被跳过的来源数。
        cancelled: usize,
    },

    #[error("规范化结果不自洽：DocId {id} 与 canonical_url {url} 不匹配")]
    InvalidNormalized { id: String, url: String },

    #[error("热力场窗口 {found} 与请求窗口 {expected} 不一致")]
    WindowMismatch { expected: String, found: String },

    #[error("热力场算法版本 {found} 与当前版本 {expected} 不一致")]
    AlgoVersionMismatch { found: String, expected: String },

    #[error("契约错误：{0}")]
    Contract(#[from] ContractError),

    #[error("离线夹具错误：{0}")]
    Cassette(#[from] CassetteError),

    #[error("存储错误：{0}")]
    Store(#[from] pinfall_store::StoreError),

    #[error("构建失败且运行状态标记也失败：构建错误：{build}；fail_run 错误：{fail_run}")]
    BuildAndFailRun {
        #[source]
        build: Box<PipelineError>,
        fail_run: pinfall_store::StoreError,
    },
}

/// 流水线结果类型。
pub type PipelineResult<T> = std::result::Result<T, PipelineError>;

pub(crate) fn window_token(window: &Window) -> String {
    format!(
        "{}..{}",
        window.start_utc.to_rfc3339(),
        window.end_utc.to_rfc3339()
    )
}
