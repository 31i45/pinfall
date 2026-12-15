//! 阶段编排：`collect → normalize → anchor → keyword → heat → snapshot`。
//!
//! 本 crate 只持有 trait 与阶段顺序，不复制 S1–S4 的任何算法；
//! 缺任一阶段实现都会返回 [`PipelineError::MissingStage`]，绝不空跑。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use pinfall_store::{
    DocumentInput, RunCounts, RunKind, SnapshotMeta, SourceCount, Store, StoredDocument,
};
use pinfall_types::{
    AlgoVersion, AnchoredDocument, Baseline, Deduper, DocId, Granularity, HeatConfig, HeatEngine,
    HeatField, HeatInput, KeywordExtractor, KeywordSet, NormalizedDocument, PlaceAnchorer,
    ProvenanceInput, RawItem, Result as ContractResult, Source, SourceId, Window, WindowCoverage,
    canonical_digest,
};
use tracing::{debug, warn};

use crate::error::{PipelineError, PipelineResult, Stage, window_token};

/// 规范化阶段接口。
///
/// S1 已按契约负责 `RawItem → NormalizedDocument`，但没有在 `pinfall-types` 暴露 trait；
/// 这里以注入回调的方式消费该能力，避免让 `pinfall-ingest` 反向依赖 pipeline。
pub trait Normalize: Send + Sync {
    /// 把单条原始条目规范化为稳定文档。
    fn normalize(&self, item: &RawItem) -> ContractResult<NormalizedDocument>;
}

impl<F> Normalize for F
where
    F: Fn(&RawItem) -> ContractResult<NormalizedDocument> + Send + Sync,
{
    fn normalize(&self, item: &RawItem) -> ContractResult<NormalizedDocument> {
        self(item)
    }
}

/// 构建产物中的一条完整文档链。
#[derive(Debug, Clone)]
pub struct BuildDocument {
    /// 原始条目。
    pub raw: RawItem,
    /// 规范化文档。
    pub normalized: NormalizedDocument,
    /// 锚定文档。
    pub anchored: AnchoredDocument,
}

/// 一次全量构建的完整产物。
#[derive(Debug, Clone)]
pub struct BuildOutput {
    /// 构建窗口。
    pub window: Window,
    /// 热度场。
    pub field: HeatField,
    /// 关键词结果。
    pub keywords: KeywordSet,
    /// 落在窗口内、进入统计的文档。
    pub documents: Vec<BuildDocument>,
    /// 采集到的原始条目数（去重后）。
    pub raw_count: usize,
    /// 因发布时间落在窗口外而跳过的文档数。
    pub skipped_outside_window: u32,
    /// 因缺少发布时间而无法归属窗口的文档数。
    pub skipped_undated: u32,
    /// 窗口内未锚定到任何地点、因此不产生热度单元的文档数。
    pub unanchored_documents: u32,
    /// 规范化阶段因 `DocId`/同发布者标题重复而丢弃的文档数。
    pub deduplicated_documents: u32,
    /// 各来源贡献的文档数，按来源标识升序。
    pub source_counts: Vec<SourceCount>,
    /// 本轮采集每个来源的结局，按注入顺序；与 `source_counts` 互补：
    /// 前者说明「贡献了多少」，这里说明「抓没抓到、为什么没抓到」。
    pub source_statuses: Vec<SourceStatus>,
}

impl BuildOutput {
    /// 写入存储所需的借用视图。
    pub fn document_inputs(&self) -> Vec<DocumentInput<'_>> {
        self.documents
            .iter()
            .map(|document| DocumentInput {
                raw: &document.raw,
                normalized: &document.normalized,
                anchored: &document.anchored,
            })
            .collect()
    }
}

/// 单个来源在一轮采集中的结局。
///
/// 这是给运维看的结构化记录：`Failed` 保留错误文本但不改变 partial 语义，
/// `TimedOut` 表示全局截止时仍未返回，`Cancelled` 表示截止到点后被跳过的来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceOutcome {
    /// 抓取成功，`items` 为该来源返回的原始条目数（去重前）。
    Succeeded {
        /// 原始条目数。
        items: usize,
    },
    /// 抓取失败（网络、解析或契约错误）。
    Failed {
        /// 错误文本。
        error: String,
    },
    /// 全局截止时间到点时仍未返回。
    TimedOut,
    /// 全局截止时间已过，来源没有被启动。
    Cancelled,
}

/// 单个来源在一轮采集中的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStatus {
    /// 来源标识。
    pub source: SourceId,
    /// 结局。
    pub outcome: SourceOutcome,
}

impl SourceStatus {
    /// 是否成功抓到数据。
    pub fn is_success(&self) -> bool {
        matches!(self.outcome, SourceOutcome::Succeeded { .. })
    }
}

/// 一轮采集的结果：条目 + 每源结局。
///
/// `items` 按流水线注入顺序、来源内按原始顺序聚合，与并发度无关：并发只改变
/// 抓取发生的时间，不改变结果顺序与计数。
#[derive(Debug, Clone, Default)]
pub struct CollectOutput {
    /// 聚合后的原始条目（已按 `(source, url)` 去重并应用 `limit`）。
    pub items: Vec<RawItem>,
    /// 与注入顺序一致的每源状态。
    pub statuses: Vec<SourceStatus>,
}

/// 并发工作线程回传的单源抓取结果。
enum Fetched {
    Items(Vec<RawItem>),
    Failed(pinfall_types::Error),
    Cancelled,
}

/// 可组合的流水线；每个阶段都可以单独执行以便调试。
pub struct Pipeline {
    sources: Vec<Arc<dyn Source>>,
    normalizer: Option<Box<dyn Normalize>>,
    anchorer: Option<Box<dyn PlaceAnchorer>>,
    extractor: Option<Box<dyn KeywordExtractor>>,
    engine: Option<Box<dyn HeatEngine>>,
    allow_partial_sources: bool,
    concurrency: usize,
    collect_deadline: Option<Duration>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            normalizer: None,
            anchorer: None,
            extractor: None,
            engine: None,
            allow_partial_sources: false,
            concurrency: 1,
            collect_deadline: None,
        }
    }
}

impl Pipeline {
    /// 空流水线；所有阶段都需要显式注入。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一个采集源。
    pub fn with_source(mut self, source: impl Source + 'static) -> Self {
        self.sources.push(Arc::new(source));
        self
    }

    /// 追加一个共享采集源（例如 S1 `Collector` 已装配并限速的来源）。
    pub fn with_shared_source(mut self, source: Arc<dyn Source>) -> Self {
        self.sources.push(source);
        self
    }

    /// 设置采集并发路数；`0` 与 `1` 都表示严格串行。
    ///
    /// 并发度来自采集配置（`IngestConfig::concurrency`），不在界面里写死。
    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency.max(1);
        self
    }

    /// 设置采集全局截止时间；不设置表示不设上限。
    ///
    /// 到点后流水线立即返回已完成的部分，未完成来源记为超时/取消，不再等待。
    pub fn with_collect_deadline(mut self, deadline: Option<Duration>) -> Self {
        self.collect_deadline = deadline;
        self
    }

    /// 单个来源失败时是否继续使用其余来源。
    ///
    /// 默认关闭：库本身仍提供严格语义，任一来源失败即失败。M6.1 起 CLI 的
    /// `--live` 装配（`live::pipeline`）对 `app`/`full` 两个预设都打开它，
    /// 避免一个不可达来源让整次构建没有数据；全部来源都失败时仍然报错。
    pub fn with_partial_sources(mut self, allow: bool) -> Self {
        self.allow_partial_sources = allow;
        self
    }

    /// 注入规范化实现。
    pub fn with_normalizer(mut self, normalizer: impl Normalize + 'static) -> Self {
        self.normalizer = Some(Box::new(normalizer));
        self
    }

    /// 注入地点锚定实现。
    pub fn with_anchorer(mut self, anchorer: impl PlaceAnchorer + 'static) -> Self {
        self.anchorer = Some(Box::new(anchorer));
        self
    }

    /// 注入关键词抽取实现。
    pub fn with_keyword_extractor(mut self, extractor: impl KeywordExtractor + 'static) -> Self {
        self.extractor = Some(Box::new(extractor));
        self
    }

    /// 注入热度引擎实现。
    pub fn with_heat_engine(mut self, engine: impl HeatEngine + 'static) -> Self {
        self.engine = Some(Box::new(engine));
        self
    }

    /// 检查全量构建所需的五个阶段是否齐全，返回第一个缺失项。
    pub fn ensure_ready(&self) -> PipelineResult<()> {
        if self.sources.is_empty() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Source,
            });
        }
        if self.normalizer.is_none() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Normalize,
            });
        }
        if self.anchorer.is_none() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Anchor,
            });
        }
        if self.extractor.is_none() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Keyword,
            });
        }
        if self.engine.is_none() {
            return Err(PipelineError::MissingStage { stage: Stage::Heat });
        }
        Ok(())
    }

    /// 单步：采集。按注入顺序聚合，按 `(source, url)` 去重，`limit` 为全局上限。
    pub fn collect(&self, since: DateTime<Utc>, limit: usize) -> PipelineResult<Vec<RawItem>> {
        self.collect_details(limit, move |source| source.fetch(since, limit))
            .map(|output| output.items)
    }

    /// 单步：采集一个完整窗口。窗外记录先过滤，再按 `(source, url)` 去重并限量。
    pub fn collect_window(&self, window: &Window, limit: usize) -> PipelineResult<Vec<RawItem>> {
        self.collect_window_details(window, limit)
            .map(|output| output.items)
    }

    /// 单步：采集一个完整窗口，并保留每个来源的结局（构建产物与 CLI 汇总都用它）。
    pub fn collect_window_details(
        &self,
        window: &Window,
        limit: usize,
    ) -> PipelineResult<CollectOutput> {
        let window = window.clone();
        self.collect_details(limit, move |source| source.fetch_window(&window, limit))
    }

    /// 单步：采集并保留每源结局；`fetch` 决定按 `since` 还是按窗口抓取。
    pub fn collect_details<F>(&self, limit: usize, fetch: F) -> PipelineResult<CollectOutput>
    where
        F: Fn(&dyn Source) -> ContractResult<Vec<RawItem>> + Send + Sync + 'static,
    {
        if self.sources.is_empty() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Source,
            });
        }
        if limit == 0 {
            return Ok(CollectOutput::default());
        }

        let fetch = Arc::new(fetch);
        let outcomes = if self.concurrency > 1 && self.sources.len() > 1 {
            self.fetch_concurrently(&fetch)
        } else {
            self.fetch_serially(fetch.as_ref())
        };
        self.merge_fetched(outcomes, limit)
    }

    /// 串行抓取：完全保留旧语义（按注入顺序逐个抓取）。
    fn fetch_serially<F>(&self, fetch: &F) -> Vec<Option<Fetched>>
    where
        F: Fn(&dyn Source) -> ContractResult<Vec<RawItem>>,
    {
        let started = Instant::now();
        self.sources
            .iter()
            .map(|source| {
                if self
                    .collect_deadline
                    .is_some_and(|deadline| started.elapsed() >= deadline)
                {
                    return Some(Fetched::Cancelled);
                }
                Some(match fetch(source.as_ref()) {
                    Ok(items) => Fetched::Items(items),
                    Err(error) => Fetched::Failed(error),
                })
            })
            .collect()
    }

    /// 有界并发抓取：`concurrency` 个工作线程共享一个游标，结果按来源下标回传。
    ///
    /// 截止时间到点后立即停止收集（不 join 未完成线程），未回传的来源由调用方记成
    /// 超时；已经完成的来源不受影响，因此不会静默丢掉已完成的部分。
    fn fetch_concurrently<F>(&self, fetch: &Arc<F>) -> Vec<Option<Fetched>>
    where
        F: Fn(&dyn Source) -> ContractResult<Vec<RawItem>> + Send + Sync + 'static,
    {
        let total = self.sources.len();
        let workers = self.concurrency.min(total);
        let started = Instant::now();
        let deadline = self.collect_deadline;
        let cursor = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = mpsc::channel();

        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let sources = self.sources.clone();
            let cursor = Arc::clone(&cursor);
            let sender = sender.clone();
            let fetch = Arc::clone(fetch);
            handles.push(std::thread::spawn(move || {
                loop {
                    let index = cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = sources.get(index) else {
                        return;
                    };
                    if deadline.is_some_and(|limit| started.elapsed() >= limit) {
                        let _ = sender.send((index, Fetched::Cancelled));
                        continue;
                    }
                    let outcome = match fetch(source.as_ref()) {
                        Ok(items) => Fetched::Items(items),
                        Err(error) => Fetched::Failed(error),
                    };
                    if sender.send((index, outcome)).is_err() {
                        return;
                    }
                }
            }));
        }
        drop(sender);
        // 线程只持有 `Arc` 克隆与自己的号码，随请求超时自然结束；这里必须放手，
        // 否则 45 秒截止会被最慢的那个来源拖成「等它超时」。
        drop(handles);

        let mut outcomes: Vec<Option<Fetched>> = (0..total).map(|_| None).collect();
        let mut received = 0usize;
        while received < total {
            let message = match deadline {
                None => receiver.recv().ok(),
                Some(limit) => {
                    let remaining = limit.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        None
                    } else {
                        receiver.recv_timeout(remaining).ok()
                    }
                }
            };
            let Some((index, outcome)) = message else {
                break;
            };
            if outcomes[index].is_none() {
                received += 1;
            }
            outcomes[index] = Some(outcome);
        }
        outcomes
    }

    /// 按注入顺序合并抓取结果：顺序、去重、`limit` 与每源状态都在这里一次性确定。
    fn merge_fetched(
        &self,
        mut outcomes: Vec<Option<Fetched>>,
        limit: usize,
    ) -> PipelineResult<CollectOutput> {
        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        let mut statuses = Vec::with_capacity(outcomes.len());
        let mut succeeded = 0usize;
        let mut timed_out = 0usize;
        let mut cancelled = 0usize;
        let mut first_error = None;

        for (index, source) in self.sources.iter().enumerate() {
            let expected = source.id();
            let status = match outcomes[index].take() {
                Some(Fetched::Items(fetched)) => {
                    succeeded += 1;
                    let count = fetched.len();
                    for item in fetched {
                        if item.source != expected {
                            return Err(PipelineError::SourceMismatch {
                                expected: expected.to_string(),
                                actual: item.source.to_string(),
                            });
                        }
                        if seen.insert((item.source.clone(), item.url.clone())) {
                            items.push(item);
                        }
                    }
                    SourceStatus {
                        source: expected,
                        outcome: SourceOutcome::Succeeded { items: count },
                    }
                }
                Some(Fetched::Failed(error)) if self.allow_partial_sources => {
                    warn!(
                        source = %expected,
                        error = %error,
                        "采集源失败，继续使用其余来源"
                    );
                    let status = SourceStatus {
                        source: expected,
                        outcome: SourceOutcome::Failed {
                            error: error.to_string(),
                        },
                    };
                    first_error.get_or_insert(PipelineError::Stage {
                        stage: Stage::Source,
                        source: error,
                    });
                    status
                }
                Some(Fetched::Failed(source)) => {
                    return Err(PipelineError::Stage {
                        stage: Stage::Source,
                        source,
                    });
                }
                Some(Fetched::Cancelled) => {
                    cancelled += 1;
                    SourceStatus {
                        source: expected,
                        outcome: SourceOutcome::Cancelled,
                    }
                }
                None => {
                    timed_out += 1;
                    SourceStatus {
                        source: expected,
                        outcome: SourceOutcome::TimedOut,
                    }
                }
            };
            statuses.push(status);
        }

        if succeeded == 0 {
            if let Some(error) = first_error {
                return Err(error);
            }
            // 没有任何来源在截止前完成：不产出空快照，显式失败。
            return Err(PipelineError::NoSourceCompleted {
                total: statuses.len(),
                timed_out,
                cancelled,
            });
        }
        items.truncate(limit);
        Ok(CollectOutput { items, statuses })
    }

    /// 单步：规范化。结果保持采集顺序，并按 URL 与同源标题指纹去重。
    pub fn normalize(&self, items: &[RawItem]) -> PipelineResult<Vec<NormalizedDocument>> {
        Ok(self
            .normalize_pairs(items)?
            .into_iter()
            .map(|(_, document)| document)
            .collect())
    }

    /// 单步：规范化并保留与原始条目的配对，供 `collect` 写库使用。
    pub fn normalize_with_raw(
        &self,
        items: &[RawItem],
    ) -> PipelineResult<Vec<(RawItem, NormalizedDocument)>> {
        self.normalize_pairs(items)
    }

    fn normalize_pairs(
        &self,
        items: &[RawItem],
    ) -> PipelineResult<Vec<(RawItem, NormalizedDocument)>> {
        let normalizer = self
            .normalizer
            .as_deref()
            .ok_or(PipelineError::MissingStage {
                stage: Stage::Normalize,
            })?;
        let mut out = Vec::with_capacity(items.len());
        let mut deduper = Deduper::new();
        for item in items {
            let document = normalizer
                .normalize(item)
                .map_err(|source| PipelineError::Stage {
                    stage: Stage::Normalize,
                    source,
                })?;
            if document.id != DocId::from_url(&document.canonical_url) {
                return Err(PipelineError::InvalidNormalized {
                    id: document.id.to_hex(),
                    url: document.canonical_url,
                });
            }
            if deduper.accept(&document) {
                out.push((item.clone(), document));
            } else {
                warn!(
                    doc_id = %document.id,
                    url = %document.canonical_url,
                    "重复 DocId 或同源标题，保留先出现的条目"
                );
            }
        }
        Ok(out)
    }

    /// 单步：锚定。
    pub fn anchor(
        &self,
        documents: &[NormalizedDocument],
    ) -> PipelineResult<Vec<AnchoredDocument>> {
        let anchorer = self
            .anchorer
            .as_deref()
            .ok_or(PipelineError::MissingStage {
                stage: Stage::Anchor,
            })?;
        Ok(documents
            .iter()
            .map(|document| AnchoredDocument {
                doc: document.clone(),
                places: anchorer.anchor(document),
            })
            .collect())
    }

    /// 单步：关键词。
    pub fn keywords(
        &self,
        documents: &[AnchoredDocument],
        window: &Window,
    ) -> PipelineResult<KeywordSet> {
        let extractor = self
            .extractor
            .as_deref()
            .ok_or(PipelineError::MissingStage {
                stage: Stage::Keyword,
            })?;
        extractor
            .extract(documents, window)
            .map_err(|source| PipelineError::Stage {
                stage: Stage::Keyword,
                source,
            })
    }

    /// 单步：热度。
    pub fn heat(&self, input: &HeatInput, config: &HeatConfig) -> PipelineResult<HeatField> {
        let engine = self
            .engine
            .as_deref()
            .ok_or(PipelineError::MissingStage { stage: Stage::Heat })?;
        engine
            .compute(input, config)
            .map_err(|source| PipelineError::Stage {
                stage: Stage::Heat,
                source,
            })
    }

    /// 全量构建：五阶段全部执行，空输入也会走完关键词与热度阶段。
    ///
    /// `stored` 是库内已在窗口中的文档，`keyword_history` 是窗口前已锚定的基线文档。
    /// 当前窗口统计 = 库内窗口文档 ∪ 本次抓取文档，按 `DocId` 去重，同一 `DocId`
    /// 以本次抓取为准，并按 `DocId` 稳定排序；`keyword_history` 只补充窗口前的历史，
    /// 且排除当前窗口的 `DocId`。
    pub fn build(
        &self,
        window: &Window,
        config: &HeatConfig,
        baseline: Baseline,
        stored: &[StoredDocument],
        keyword_history: &[AnchoredDocument],
        limit: usize,
    ) -> PipelineResult<BuildOutput> {
        self.run_build(BuildRequest {
            window,
            config,
            baseline,
            stored,
            keyword_history,
            limit,
            coverage: None,
        })
    }

    /// 全量构建并附带窗口覆盖摘要（GDELT 批次证据）。
    fn run_build(&self, request: BuildRequest<'_>) -> PipelineResult<BuildOutput> {
        let BuildRequest {
            window,
            config,
            baseline,
            stored,
            keyword_history,
            limit,
            coverage,
        } = request;
        self.ensure_ready()?;

        let collected = self.collect_window_details(window, limit)?;
        let raw = collected.items;
        let source_statuses = collected.statuses;
        let pairs = self.normalize_pairs(&raw)?;
        let deduplicated_documents =
            u32::try_from(raw.len().saturating_sub(pairs.len())).unwrap_or(u32::MAX);
        let normalized: Vec<NormalizedDocument> =
            pairs.iter().map(|(_, document)| document.clone()).collect();
        let anchored = self.anchor(&normalized)?;

        let mut fetched = Vec::new();
        let mut skipped_outside_window = 0u32;
        let mut skipped_undated = 0u32;
        for (index, document) in anchored.into_iter().enumerate() {
            match document.doc.published_at {
                None => skipped_undated += 1,
                Some(at) if window.contains(at) => {
                    let (raw_item, _) = &pairs[index];
                    fetched.push(BuildDocument {
                        raw: raw_item.clone(),
                        normalized: document.doc.clone(),
                        anchored: document,
                    });
                }
                Some(_) => skipped_outside_window += 1,
            }
        }

        if skipped_undated > 0 {
            warn!(
                window = %window_token(window),
                count = skipped_undated,
                "缺少发布时间的文档无法归属窗口，已排除"
            );
        }
        if skipped_outside_window > 0 {
            debug!(
                window = %window_token(window),
                count = skipped_outside_window,
                "发布时间落在窗口外的文档已排除"
            );
        }

        let documents = merge_with_stored(window, stored, fetched);
        let unanchored_documents = u32::try_from(
            documents
                .iter()
                .filter(|doc| doc.anchored.places.is_empty())
                .count(),
        )
        .unwrap_or(u32::MAX);

        let anchored_docs: Vec<AnchoredDocument> = documents
            .iter()
            .map(|document| document.anchored.clone())
            .collect();
        let current_ids: BTreeSet<DocId> = anchored_docs
            .iter()
            .map(|document| document.doc.id)
            .collect();
        let mut keyword_docs: Vec<AnchoredDocument> = keyword_history
            .iter()
            .filter(|document| !current_ids.contains(&document.doc.id))
            .cloned()
            .collect();
        keyword_docs.extend(anchored_docs.iter().cloned());
        let keywords = self.keywords(&keyword_docs, window)?;
        let source_counts = count_sources(&anchored_docs);
        let input = HeatInput {
            window: window.clone(),
            docs: anchored_docs,
            keywords: keywords.clone(),
            baseline,
            provenance: ProvenanceInput {
                unanchored_documents,
                deduplicated_documents,
                gdelt_batches_observed: coverage.map_or(0, |value| value.gdelt_batches_observed),
                gdelt_batches_expected: coverage.and_then(|value| value.gdelt_batches_expected),
            },
        };
        let field = self.heat(&input, config)?;

        if field.window != *window {
            return Err(PipelineError::WindowMismatch {
                expected: window_token(window),
                found: window_token(&field.window),
            });
        }
        let expected_algo = AlgoVersion::current().to_string();
        if field.algo_version != expected_algo {
            return Err(PipelineError::AlgoVersionMismatch {
                found: field.algo_version,
                expected: expected_algo,
            });
        }
        field.validate().map_err(|source| PipelineError::Stage {
            stage: Stage::Heat,
            source,
        })?;

        Ok(BuildOutput {
            window: window.clone(),
            field,
            keywords,
            documents,
            raw_count: raw.len(),
            skipped_outside_window,
            skipped_undated,
            unanchored_documents,
            deduplicated_documents,
            source_counts,
            source_statuses,
        })
    }

    /// 全量构建并落库：文档、快照与运行记录在同一次调用中完成。
    ///
    /// 库内同窗口文档与本次抓取文档合并后再统计与保存；读取库内文档或计算覆盖摘要
    /// 失败时构建显式失败，不写空快照。
    pub fn build_and_store(
        &self,
        store: &Store,
        window: &Window,
        config: &HeatConfig,
        baseline: Baseline,
        limit: usize,
    ) -> PipelineResult<BuildOutput> {
        let run_id = store.start_run(RunKind::Build, Some(window))?;
        let outcome = (|| -> PipelineResult<BuildOutput> {
            let history_window = Window::new(
                window.start_utc
                    - ChronoDuration::days(i64::from(config.keyword.burst_baseline_days)),
                window.start_utc,
                Granularity::Custom,
            )?;
            let keyword_history: Vec<AnchoredDocument> = store
                .documents_in_window(&history_window)?
                .into_iter()
                .map(|document| document.anchored)
                .collect();
            let stored = store.documents_in_window(window)?;
            let coverage = store.coverage(window)?;
            if coverage.is_partial() {
                warn!(
                    window = %window_token(window),
                    observed = coverage.gdelt_batches_observed,
                    expected = coverage.gdelt_batches_expected.unwrap_or_default(),
                    documents = coverage.documents,
                    sources = coverage.distinct_sources,
                    "窗口覆盖不完整：快照只统计已采集到的文档"
                );
            }
            let output = self.run_build(BuildRequest {
                window,
                config,
                baseline,
                stored: &stored,
                keyword_history: &keyword_history,
                limit,
                coverage: Some(&coverage),
            })?;
            let inputs = output.document_inputs();
            let meta = SnapshotMeta::new(canonical_digest(config)?, output.source_counts.clone());
            store.save_build(
                run_id,
                &inputs,
                &output.field,
                &meta,
                RunCounts {
                    documents: u32::try_from(output.documents.len()).unwrap_or(u32::MAX),
                    places: u32::try_from(output.field.cells.len()).unwrap_or(u32::MAX),
                    keywords: u32::try_from(output.field.keywords.len()).unwrap_or(u32::MAX),
                },
            )?;
            Ok(output)
        })();

        match outcome {
            Ok(output) => Ok(output),
            Err(build_error) => match store.fail_run(run_id, &build_error.to_string()) {
                Ok(()) => Err(build_error),
                Err(fail_run) => Err(PipelineError::BuildAndFailRun {
                    build: Box::new(build_error),
                    fail_run,
                }),
            },
        }
    }
}

/// 一次全量构建的完整参数；`coverage` 只有落库路径才带 GDELT 批次证据。
struct BuildRequest<'a> {
    window: &'a Window,
    config: &'a HeatConfig,
    baseline: Baseline,
    stored: &'a [StoredDocument],
    keyword_history: &'a [AnchoredDocument],
    limit: usize,
    coverage: Option<&'a WindowCoverage>,
}

/// 合并库内同窗口文档与本次抓取文档。
///
/// 按 `DocId` 去重：库内文档先入表，本次抓取的同 `DocId` 文档覆盖其内容；
/// 但 `published_at` 与 `time_quality` 以库内首见值为准，窗口归属不会因重抓而漂移。
/// 输出按 `DocId` 升序，保证同一输入集合产生确定的文档顺序。
fn merge_with_stored(
    window: &Window,
    stored: &[StoredDocument],
    fetched: Vec<BuildDocument>,
) -> Vec<BuildDocument> {
    let mut merged: BTreeMap<DocId, BuildDocument> = BTreeMap::new();
    for document in stored {
        let in_window = document
            .normalized
            .published_at
            .is_some_and(|at| window.contains(at));
        if !in_window {
            continue;
        }
        merged.insert(
            document.normalized.id,
            BuildDocument {
                raw: document.raw.clone(),
                normalized: document.normalized.clone(),
                anchored: document.anchored.clone(),
            },
        );
    }
    for mut document in fetched {
        if let Some(existing) = merged.get(&document.normalized.id) {
            document.normalized.published_at = existing.normalized.published_at;
            document.normalized.time_quality = existing.normalized.time_quality;
            document.anchored.doc.published_at = existing.normalized.published_at;
            document.anchored.doc.time_quality = existing.normalized.time_quality;
        }
        merged.insert(document.normalized.id, document);
    }
    merged.into_values().collect()
}

fn count_sources(documents: &[AnchoredDocument]) -> Vec<SourceCount> {
    let mut counts: BTreeMap<SourceId, u32> = BTreeMap::new();
    for document in documents {
        *counts.entry(document.doc.source.clone()).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(source, doc_count)| SourceCount { source, doc_count })
        .collect()
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pinfall_store::StoredDocument;
    use pinfall_types::{
        AnchoredDocument, Granularity, Lang, NormalizedDocument, PublisherId, RawItem, SourceId,
        TimeQuality,
    };

    fn parts(
        url: &str,
        at: chrono::DateTime<Utc>,
    ) -> (RawItem, NormalizedDocument, AnchoredDocument) {
        let source = SourceId::new("test.feed").expect("合法来源");
        let normalized = NormalizedDocument {
            id: DocId::from_url(url),
            source: source.clone(),
            publisher: PublisherId::from_url_str(url),
            canonical_url: url.to_owned(),
            title: "Tokyo quake".to_owned(),
            summary: None,
            published_at: Some(at),
            time_quality: TimeQuality::PreciselyPublished,
            fetched_at: at,
            lang: Lang::En,
            geo_hints: Vec::new(),
        };
        let raw = RawItem {
            source: source.clone(),
            publisher: normalized.publisher.clone(),
            url: url.to_owned(),
            title: normalized.title.clone(),
            summary: None,
            published_at: Some(at),
            time_quality: TimeQuality::PreciselyPublished,
            lang_hint: Some(Lang::En),
            fetched_at: at,
            geo_hints: Vec::new(),
        };
        let anchored = AnchoredDocument {
            doc: normalized.clone(),
            places: Vec::new(),
        };
        (raw, normalized, anchored)
    }

    #[test]
    fn merge_keeps_the_first_seen_published_at() {
        let start = Utc
            .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
            .single()
            .expect("固定时刻");
        let window = Window::new(
            start,
            start + chrono::Duration::days(1),
            Granularity::Custom,
        )
        .expect("合法窗口");
        let first = start + chrono::Duration::hours(8);
        let refetched = start + chrono::Duration::hours(11);
        let url = "https://example.com/news/frozen";

        let (raw, normalized, anchored) = parts(url, first);
        let stored = vec![StoredDocument {
            raw,
            normalized,
            anchored,
        }];
        let (raw, normalized, anchored) = parts(url, refetched);
        let fetched = vec![BuildDocument {
            raw,
            normalized,
            anchored,
        }];

        let merged = merge_with_stored(&window, &stored, fetched);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].normalized.published_at, Some(first));
        assert_eq!(merged[0].anchored.doc.published_at, Some(first));
        assert_eq!(
            merged[0].normalized.time_quality,
            TimeQuality::PreciselyPublished
        );
    }
}
