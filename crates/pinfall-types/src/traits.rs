//! 流水线接口：各层实现，编排层只握 trait，禁止跨层直接调用具体类型。

use chrono::{DateTime, Utc};

use crate::config::HeatConfig;
use crate::coverage::WindowCoverage;
use crate::error::Result;
use crate::heat::{HeatField, HeatInput};
use crate::ids::SourceId;
use crate::item::{AnchoredDocument, NormalizedDocument, PlaceMention, RawItem};
use crate::keyword::KeywordSet;
use crate::time::Window;

/// 采集源：拉取自 `since` 起的条目，最多 `limit` 条。
pub trait Source: Send + Sync {
    /// 来源标识，必须与配置中的 `sources.toml` 一致。
    fn id(&self) -> SourceId;

    /// 执行一次拉取；网络或解析失败必须返回错误，不得返回部分假数据。
    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> Result<Vec<RawItem>>;

    /// 拉取指定窗口的条目：先按 `[start, end)` 过滤，再应用 `limit`。
    ///
    /// 无发布时间的条目保留，由构建阶段显式计入 `skipped_undated`；有时间的
    /// 窗外条目不得占用限额。来源可覆盖此方法以聚合多个底层分页或批次。
    fn fetch_window(&self, window: &Window, limit: usize) -> Result<Vec<RawItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut items = self.fetch(window.start_utc, usize::MAX)?;
        items.retain(|item| item.published_at.is_none_or(|at| window.contains(at)));
        items.truncate(limit);
        Ok(items)
    }
}

/// 地点锚定器：单文档 → 地点提及，低置信度必须上卷到国家。
pub trait PlaceAnchorer: Send + Sync {
    /// 返回按置信度降序、地点稳定序排列的地点提及。
    fn anchor(&self, doc: &NormalizedDocument) -> Vec<PlaceMention>;
}

/// 关键词抽取器：窗口内文档集合 → 关键词集。
pub trait KeywordExtractor: Send + Sync {
    /// 在给定窗口上抽取关键词。
    fn extract(&self, docs: &[AnchoredDocument], window: &Window) -> Result<KeywordSet>;
}

/// 热度引擎：纯计算，无 IO、无 UI；同一输入必须产出字节一致的 HeatField。
pub trait HeatEngine: Send + Sync {
    /// 计算窗口热度场。
    fn compute(&self, input: &HeatInput, config: &HeatConfig) -> Result<HeatField>;
}

/// 快照读取：UI 只通过本 trait 取数，不直接触碰 SQLite 或流水线。
pub trait HeatFieldSource: Send + Sync {
    /// 读取指定窗口的快照。
    fn load(&self, window: &Window) -> Result<HeatField>;

    /// 按请求顺序批量读取窗口，每个输入窗口必须对应一个结果。
    fn load_many(&self, windows: &[Window]) -> Vec<Result<HeatField>> {
        windows.iter().map(|window| self.load(window)).collect()
    }

    /// 一次读取快照与同一窗口的覆盖摘要。
    ///
    /// 默认实现分两次读取；能共用一个私有只读副本的实现应覆盖本方法，
    /// 避免同一窗口复制两次数据库。覆盖读取失败按「未知」处理并记录警告，
    /// 不把整窗数据一起丢弃。
    fn load_with_coverage(&self, window: &Window) -> Result<(HeatField, Option<WindowCoverage>)> {
        let field = self.load(window)?;
        let coverage = self.coverage(window)?;
        Ok((field, coverage))
    }

    /// 已保存的全部窗口，按开始时间升序。
    fn available_windows(&self) -> Result<Vec<Window>>;

    /// 窗口采集覆盖摘要；读取失败必须返回错误。
    ///
    /// 默认返回 `Ok(None)`，表示该数据源无法给出覆盖信息（未知而不是完整）；
    /// 能访问文档库的实现应覆盖本方法。
    fn coverage(&self, window: &Window) -> Result<Option<WindowCoverage>> {
        let _ = window;
        Ok(None)
    }
}
