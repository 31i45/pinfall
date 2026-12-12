//! 存储层对外返回的类型化结构：查询结果不直接暴露 SQL 行或 JSON 文本。

use chrono::{DateTime, Utc};
use pinfall_types::{
    AnchoredDocument, HeatField, HotState, NormalizedDocument, PlaceId, RawItem, SourceId, Trend,
    Window,
};
use serde::{Deserialize, Serialize};

/// 已保存的快照：内容、算法版本、配置指纹与字节摘要。
#[derive(Debug, Clone)]
pub struct StoredSnapshot {
    /// 完整热度场。
    pub field: HeatField,
    /// 生成该热力场的算法版本组合。
    pub algo_version: String,
    /// 热度配置的 canonical 摘要。
    pub config_hash: String,
    /// 快照 canonical JSON 的 SHA256 摘要。
    pub digest: String,
    /// 入库时刻（UTC）。
    pub stored_at: DateTime<Utc>,
}

/// 单个来源在窗口内的贡献。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceCount {
    /// 来源标识。
    pub source: SourceId,
    /// 该来源贡献的文档数。
    pub doc_count: u32,
}

/// 快照附带的元信息。
#[derive(Debug, Clone)]
pub struct SnapshotMeta {
    /// 生成快照所用热度配置的 canonical 摘要。
    pub config_hash: String,
    /// 各来源贡献；写入 `snapshot_sources` 供查询。
    pub sources: Vec<SourceCount>,
}

impl SnapshotMeta {
    /// 构造快照元信息。
    pub fn new(config_hash: impl Into<String>, sources: Vec<SourceCount>) -> Self {
        Self {
            config_hash: config_hash.into(),
            sources,
        }
    }
}

/// 写入 `documents` 表的一条记录：原始、规范化与锚定三个阶段。
#[derive(Debug, Clone, Copy)]
pub struct DocumentInput<'a> {
    /// 采集层原始条目。
    pub raw: &'a RawItem,
    /// 规范化文档。
    pub normalized: &'a NormalizedDocument,
    /// 锚定文档。
    pub anchored: &'a AnchoredDocument,
}

/// 从存储读回的一条文档。
#[derive(Debug, Clone)]
pub struct StoredDocument {
    /// 原始条目。
    pub raw: RawItem,
    /// 规范化文档。
    pub normalized: NormalizedDocument,
    /// 锚定文档。
    pub anchored: AnchoredDocument,
}

impl StoredDocument {
    /// 拆成写入接口需要的借用形式。
    pub fn as_input(&self) -> DocumentInput<'_> {
        DocumentInput {
            raw: &self.raw,
            normalized: &self.normalized,
            anchored: &self.anchored,
        }
    }
}

/// 两个窗口之间单个地点的变化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceDelta {
    /// 地点标识。
    pub place: PlaceId,
    /// 英文名。
    pub name_en: String,
    /// 中文名。
    pub name_zh: String,
    /// 前窗口热度。
    pub heat_before: Option<f32>,
    /// 后窗口热度。
    pub heat_after: Option<f32>,
    /// 前窗口 z-score。
    pub velocity_z_before: Option<f32>,
    /// 后窗口 z-score。
    pub velocity_z_after: Option<f32>,
    /// 热度差（仅用于展示；跨窗口比较以 z-score 为准）。
    pub heat_delta: f32,
    /// z-score 差，跨窗口比较的确定性依据。
    pub velocity_z_delta: f32,
}

/// 两个窗口的差异结果：新增、消失、升温、降温各取 top-k。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowDiff {
    /// 前窗口。
    pub before: Window,
    /// 后窗口。
    pub after: Window,
    /// 每个列表的条数上限。
    pub top_k: usize,
    /// 后窗口出现、前窗口没有的地点。
    pub added: Vec<PlaceDelta>,
    /// 前窗口出现、后窗口消失的地点。
    pub removed: Vec<PlaceDelta>,
    /// 两窗口共有且 z-score 上升最多的地点。
    pub heated: Vec<PlaceDelta>,
    /// 两窗口共有且 z-score 下降最多的地点。
    pub cooled: Vec<PlaceDelta>,
}

/// 单个地点的历史曲线点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceHistoryPoint {
    /// 该点所属窗口。
    pub window: Window,
    /// 窗口内归一化热度。
    pub heat: f32,
    /// 相对基线的 z-score。
    pub velocity_z: f32,
    /// 报道数。
    pub doc_count: u32,
    /// 热点状态。
    pub state: HotState,
    /// 趋势。
    pub trend: Trend,
}

/// 来源贡献明细：某窗口内各来源的文档数占比。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceContribution {
    /// 来源标识。
    pub source: SourceId,
    /// 该来源贡献的文档数。
    pub doc_count: u32,
    /// 占窗口总文档数的比例，量化到 4 位小数。
    pub share: f32,
}

/// 运行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunKind {
    /// 采集。
    Collect,
    /// 全量构建。
    Build,
    /// 回放。
    Replay,
    /// 基准测试。
    Bench,
}

impl RunKind {
    /// 稳定字符串键。
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Collect => "collect",
            Self::Build => "build",
            Self::Replay => "replay",
            Self::Bench => "bench",
        }
    }

    /// 从数据库字符串解析。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "collect" => Some(Self::Collect),
            "build" => Some(Self::Build),
            "replay" => Some(Self::Replay),
            "bench" => Some(Self::Bench),
            _ => None,
        }
    }
}

/// 运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunStatus {
    /// 进行中。
    Running,
    /// 成功结束。
    Succeeded,
    /// 失败结束。
    Failed,
}

impl RunStatus {
    /// 稳定字符串键。
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    /// 从数据库字符串解析。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// 运行记录。
#[derive(Debug, Clone)]
pub struct RunRecord {
    /// 自增主键。
    pub id: i64,
    /// 运行类型。
    pub kind: RunKind,
    /// 运行状态。
    pub status: RunStatus,
    /// 涉及窗口。
    pub window: Option<Window>,
    /// 算法版本。
    pub algo_version: Option<String>,
    /// 配置指纹。
    pub config_hash: Option<String>,
    /// 开始时刻。
    pub started_at: DateTime<Utc>,
    /// 结束时刻。
    pub finished_at: Option<DateTime<Utc>>,
    /// 处理文档数。
    pub documents: u32,
    /// 产出地点数。
    pub places: u32,
    /// 产出关键词数。
    pub keywords: u32,
    /// 失败信息。
    pub error: Option<String>,
}

/// 结束一次运行时写入的计数。
#[derive(Debug, Clone, Copy, Default)]
pub struct RunCounts {
    /// 处理文档数。
    pub documents: u32,
    /// 产出地点数。
    pub places: u32,
    /// 产出关键词数。
    pub keywords: u32,
}
