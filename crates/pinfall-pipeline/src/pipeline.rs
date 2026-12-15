//! 阶段编排：`collect → normalize → anchor → keyword → heat → snapshot`。
//!
//! 本 crate 只持有 trait 与阶段顺序，不复制 S1–S4 的任何算法；
//! 缺任一阶段实现都会返回 [`PipelineError::MissingStage`]，绝不空跑。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, Utc};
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

/// 把共享来源适配成流水线持有的 [`Source`]。
struct SharedSource(std::sync::Arc<dyn Source>);

impl Source for SharedSource {
    fn id(&self) -> SourceId {
        self.0.id()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> ContractResult<Vec<RawItem>> {
        self.0.fetch(since, limit)
    }

    fn fetch_window(&self, window: &Window, limit: usize) -> ContractResult<Vec<RawItem>> {
        self.0.fetch_window(window, limit)
    }
}

/// 可组合的流水线；每个阶段都可以单独执行以便调试。
#[derive(Default)]
pub struct Pipeline {
    sources: Vec<Box<dyn Source>>,
    normalizer: Option<Box<dyn Normalize>>,
    anchorer: Option<Box<dyn PlaceAnchorer>>,
    extractor: Option<Box<dyn KeywordExtractor>>,
    engine: Option<Box<dyn HeatEngine>>,
    allow_partial_sources: bool,
}

impl Pipeline {
    /// 空流水线；所有阶段都需要显式注入。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一个采集源。
    pub fn with_source(mut self, source: impl Source + 'static) -> Self {
        self.sources.push(Box::new(source));
        self
    }

    /// 追加一个共享采集源（例如 S1 `Collector` 已装配并限速的来源）。
    pub fn with_shared_source(self, source: std::sync::Arc<dyn Source>) -> Self {
        self.with_source(SharedSource(source))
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
        self.collect_with(limit, |source| source.fetch(since, limit))
    }

    /// 单步：采集一个完整窗口。窗外记录先过滤，再按 `(source, url)` 去重并限量。
    pub fn collect_window(&self, window: &Window, limit: usize) -> PipelineResult<Vec<RawItem>> {
        self.collect_with(limit, |source| source.fetch_window(window, limit))
    }

    fn collect_with(
        &self,
        limit: usize,
        mut fetch: impl FnMut(&dyn Source) -> ContractResult<Vec<RawItem>>,
    ) -> PipelineResult<Vec<RawItem>> {
        if self.sources.is_empty() {
            return Err(PipelineError::MissingStage {
                stage: Stage::Source,
            });
        }
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        let mut succeeded = 0usize;
        let mut first_error = None;
        for source in &self.sources {
            let expected = source.id();
            let fetched = match fetch(source.as_ref()) {
                Ok(fetched) => {
                    succeeded += 1;
                    fetched
                }
                Err(error) if self.allow_partial_sources => {
                    tracing::warn!(
                        source = %expected,
                        error = %error,
                        "采集源失败，继续使用其余来源"
                    );
                    first_error.get_or_insert(PipelineError::Stage {
                        stage: Stage::Source,
                        source: error,
                    });
                    continue;
                }
                Err(source) => {
                    return Err(PipelineError::Stage {
                        stage: Stage::Source,
                        source,
                    });
                }
            };
            for item in fetched {
                if item.source != expected {
                    return Err(PipelineError::SourceMismatch {
                        expected: expected.to_string(),
                        actual: item.source.to_string(),
                    });
                }
                if seen.insert((item.source.clone(), item.url.clone())) {
                    items.push(item);
                    if items.len() >= limit {
                        return Ok(items);
                    }
                }
            }
        }
        if succeeded == 0
            && let Some(error) = first_error
        {
            return Err(error);
        }
        Ok(items)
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

        let raw = self.collect_window(window, limit)?;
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
                window.start_utc - Duration::days(i64::from(config.keyword.burst_baseline_days)),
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
