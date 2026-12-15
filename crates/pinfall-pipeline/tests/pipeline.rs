//! 流水线测试：缺阶段必须报错、单步可执行、离线夹具可重放。

use chrono::{DateTime, Duration, TimeZone, Utc};
use pinfall_pipeline::{Cassette, Pipeline, PipelineError, Stage};
use pinfall_store::{DocumentInput, RunStatus, SnapshotMeta, Store};
use pinfall_types::{
    AlgoVersion, AnchoredDocument, Baseline, DocId, HeatConfig, HeatEngine, HeatField, HeatInput,
    KeywordExtractor, KeywordSet, NormalizedDocument, PlaceAnchorer, PlaceMention, RawItem,
    Result as ContractResult, Source, SourceId, Window, canonical_digest,
};
use std::sync::{Arc, Mutex};

struct NullSource;

impl Source for NullSource {
    fn id(&self) -> SourceId {
        SourceId::new("null").expect("合法来源")
    }

    fn fetch(&self, _since: DateTime<Utc>, _limit: usize) -> ContractResult<Vec<RawItem>> {
        Ok(Vec::new())
    }
}

#[derive(Clone)]
struct FixedSource {
    id: SourceId,
    items: Vec<RawItem>,
}

impl Source for FixedSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> ContractResult<Vec<RawItem>> {
        Ok(self
            .items
            .iter()
            .filter(|item| item.published_at.is_none_or(|at| at >= since))
            .take(limit)
            .cloned()
            .collect())
    }
}

struct MutableSource {
    id: SourceId,
    items: Arc<Mutex<Vec<RawItem>>>,
}

impl Source for MutableSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> ContractResult<Vec<RawItem>> {
        Ok(self
            .items
            .lock()
            .expect("条目锁")
            .iter()
            .filter(|item| item.published_at.is_none_or(|at| at >= since))
            .take(limit)
            .cloned()
            .collect())
    }
}

struct FailingSource;

impl Source for FailingSource {
    fn id(&self) -> SourceId {
        SourceId::new("broken.feed").expect("合法来源")
    }

    fn fetch(&self, _since: DateTime<Utc>, _limit: usize) -> ContractResult<Vec<RawItem>> {
        Err(pinfall_types::Error::NotCanonical("测试失败源"))
    }
}

struct WindowOnlySource {
    item: RawItem,
}

impl Source for WindowOnlySource {
    fn id(&self) -> SourceId {
        self.item.source.clone()
    }

    fn fetch(&self, _since: DateTime<Utc>, _limit: usize) -> ContractResult<Vec<RawItem>> {
        Ok(Vec::new())
    }

    fn fetch_window(&self, window: &Window, limit: usize) -> ContractResult<Vec<RawItem>> {
        assert!(window.contains(self.item.published_at.expect("测试条目有时间")));
        Ok(vec![self.item.clone()].into_iter().take(limit).collect())
    }
}

fn raw_item(source: &SourceId, url: &str, at: DateTime<Utc>) -> RawItem {
    RawItem {
        source: source.clone(),
        publisher: None,
        url: url.to_owned(),
        title: url.to_owned(),
        summary: None,
        published_at: Some(at),
        time_quality: pinfall_types::TimeQuality::PreciselyPublished,
        lang_hint: None,
        fetched_at: at,
        geo_hints: Vec::new(),
    }
}

struct NullAnchorer;

impl PlaceAnchorer for NullAnchorer {
    fn anchor(&self, _doc: &NormalizedDocument) -> Vec<PlaceMention> {
        Vec::new()
    }
}

struct NullExtractor;

impl KeywordExtractor for NullExtractor {
    fn extract(&self, _docs: &[AnchoredDocument], window: &Window) -> ContractResult<KeywordSet> {
        Ok(KeywordSet::empty(window.clone()))
    }
}

#[derive(Clone)]
struct RecordingExtractor(Arc<Mutex<Vec<DocId>>>);

impl KeywordExtractor for RecordingExtractor {
    fn extract(&self, docs: &[AnchoredDocument], window: &Window) -> ContractResult<KeywordSet> {
        self.0
            .lock()
            .expect("记录锁")
            .extend(docs.iter().map(|document| document.doc.id));
        Ok(KeywordSet::empty(window.clone()))
    }
}

struct NullEngine;

impl HeatEngine for NullEngine {
    fn compute(&self, input: &HeatInput, _config: &HeatConfig) -> ContractResult<HeatField> {
        Ok(HeatField::empty(
            input.window.clone(),
            AlgoVersion::current().to_string(),
            Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
                .single()
                .expect("固定时刻"),
        ))
    }
}

fn null_normalize(item: &RawItem) -> ContractResult<NormalizedDocument> {
    Ok(NormalizedDocument {
        id: pinfall_types::DocId::from_url(&item.url),
        source: item.source.clone(),
        publisher: item
            .publisher
            .clone()
            .or_else(|| pinfall_types::PublisherId::from_url_str(&item.url)),
        canonical_url: item.url.clone(),
        title: item.title.clone(),
        summary: item.summary.clone(),
        published_at: item.published_at,
        time_quality: item.time_quality,
        fetched_at: item.fetched_at,
        lang: item.lang_hint.unwrap_or(pinfall_types::Lang::Unknown),
        geo_hints: item.geo_hints.clone(),
    })
}

#[test]
fn missing_stages_are_reported_in_order() {
    assert!(matches!(
        Pipeline::new().ensure_ready(),
        Err(PipelineError::MissingStage {
            stage: Stage::Source
        })
    ));
    assert!(matches!(
        Pipeline::new().with_source(NullSource).ensure_ready(),
        Err(PipelineError::MissingStage {
            stage: Stage::Normalize
        })
    ));
    assert!(matches!(
        Pipeline::new()
            .with_source(NullSource)
            .with_normalizer(null_normalize)
            .ensure_ready(),
        Err(PipelineError::MissingStage {
            stage: Stage::Anchor
        })
    ));
    assert!(matches!(
        Pipeline::new()
            .with_source(NullSource)
            .with_normalizer(null_normalize)
            .with_anchorer(NullAnchorer)
            .ensure_ready(),
        Err(PipelineError::MissingStage {
            stage: Stage::Keyword
        })
    ));
    assert!(matches!(
        Pipeline::new()
            .with_source(NullSource)
            .with_normalizer(null_normalize)
            .with_anchorer(NullAnchorer)
            .with_keyword_extractor(NullExtractor)
            .ensure_ready(),
        Err(PipelineError::MissingStage { stage: Stage::Heat })
    ));
    Pipeline::new()
        .with_source(NullSource)
        .with_normalizer(null_normalize)
        .with_anchorer(NullAnchorer)
        .with_keyword_extractor(NullExtractor)
        .with_heat_engine(NullEngine)
        .ensure_ready()
        .expect("五阶段齐全");
}

#[test]
fn single_steps_do_not_run_missing_stages() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("固定时刻");
    let window = Window::ending_at(
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        pinfall_types::Granularity::Day,
    )
    .expect("合法窗口");

    assert!(matches!(
        Pipeline::new().collect(since, 10),
        Err(PipelineError::MissingStage {
            stage: Stage::Source
        })
    ));
    assert!(matches!(
        Pipeline::new().normalize(&[]),
        Err(PipelineError::MissingStage {
            stage: Stage::Normalize
        })
    ));
    let pipeline = Pipeline::new().with_source(NullSource);
    assert!(matches!(
        pipeline.anchor(&[]),
        Err(PipelineError::MissingStage {
            stage: Stage::Anchor
        })
    ));
    assert!(matches!(
        pipeline.keywords(&[], &window),
        Err(PipelineError::MissingStage {
            stage: Stage::Keyword
        })
    ));
    let input = HeatInput {
        window: window.clone(),
        docs: Vec::new(),
        keywords: KeywordSet::empty(window),
        baseline: Baseline::default(),
        provenance: pinfall_types::ProvenanceInput::default(),
    };
    assert!(matches!(
        pipeline.heat(&input, &HeatConfig::load_embedded().expect("配置合法")),
        Err(PipelineError::MissingStage { stage: Stage::Heat })
    ));
}

#[test]
fn build_collects_the_full_window_before_applying_limit() {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");
    let end = Utc
        .with_ymd_and_hms(2026, 12, 11, 13, 0, 0)
        .single()
        .expect("固定时刻");
    let window = Window::new(start, end, pinfall_types::Granularity::Custom).expect("合法窗口");
    let id = SourceId::new("fixed.feed").expect("合法来源");
    let source = FixedSource {
        id: id.clone(),
        items: vec![
            raw_item(&id, "https://news.example/future", end),
            raw_item(
                &id,
                "https://news.example/inside",
                start + Duration::minutes(30),
            ),
        ],
    };
    let pipeline = Pipeline::new()
        .with_source(source)
        .with_normalizer(null_normalize)
        .with_anchorer(NullAnchorer)
        .with_keyword_extractor(NullExtractor)
        .with_heat_engine(NullEngine);

    let collected = pipeline.collect_window(&window, 1).expect("窗口采集");
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].url, "https://news.example/inside");

    let output = pipeline
        .build(
            &window,
            &HeatConfig::load_embedded().expect("配置合法"),
            Baseline::default(),
            &[],
            &[],
            1,
        )
        .expect("窗口构建");
    assert_eq!(output.raw_count, 1);
    assert_eq!(output.documents.len(), 1);
    assert_eq!(output.documents[0].raw.url, "https://news.example/inside");
    assert_eq!(output.skipped_outside_window, 0);
}

#[test]
fn shared_source_delegates_window_fetch_to_the_original_source() {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 30, 0)
        .single()
        .expect("固定时刻");
    let id = SourceId::new("window.only").expect("合法来源");
    let source = Arc::new(WindowOnlySource {
        item: raw_item(&id, "https://news.example/window", at),
    });
    let window = Window::new(
        at - Duration::minutes(30),
        at + Duration::minutes(30),
        pinfall_types::Granularity::Custom,
    )
    .expect("合法窗口");
    let pipeline = Pipeline::new().with_shared_source(source);

    let items = pipeline.collect_window(&window, 1).expect("委托窗口采集");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://news.example/window");
}

#[test]
fn partial_sources_skip_one_failure_but_strict_rejects_it() {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");
    let good = SourceId::new("good.feed").expect("合法来源");
    let source = FixedSource {
        id: good.clone(),
        items: vec![raw_item(&good, "https://news.example/good", at)],
    };

    let strict = Pipeline::new()
        .with_source(FailingSource)
        .with_source(source.clone());
    assert!(matches!(
        strict.collect(at, 10),
        Err(PipelineError::Stage {
            stage: Stage::Source,
            ..
        })
    ));

    let partial = Pipeline::new()
        .with_source(FailingSource)
        .with_source(source)
        .with_partial_sources(true);
    let items = partial.collect(at, 10).expect("允许跳过失败来源");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://news.example/good");
}

#[test]
fn partial_sources_still_fail_when_every_source_fails() {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");
    let pipeline = Pipeline::new()
        .with_source(FailingSource)
        .with_partial_sources(true);
    assert!(matches!(
        pipeline.collect(at, 10),
        Err(PipelineError::Stage {
            stage: Stage::Source,
            ..
        })
    ));
}

#[test]
fn normalization_shares_collector_title_deduplication_semantics() {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");
    let first_source = SourceId::new("first.feed").expect("合法来源");
    let second_source = SourceId::new("second.feed").expect("合法来源");
    let mut first = raw_item(&first_source, "https://a.example/1", at);
    first.title = "Central Bank Cuts".to_owned();
    let mut duplicate = raw_item(&first_source, "https://a.example/2", at);
    duplicate.title = "central bank cuts".to_owned();
    let mut independent = raw_item(&second_source, "https://b.example/1", at);
    independent.title = "CENTRAL BANK CUTS".to_owned();
    let pipeline = Pipeline::new().with_normalizer(null_normalize);

    let docs = pipeline
        .normalize(&[first, duplicate, independent])
        .expect("规范化");
    let urls: Vec<&str> = docs.iter().map(|doc| doc.canonical_url.as_str()).collect();
    assert_eq!(
        urls,
        ["https://a.example/1", "https://b.example/1"],
        "同源标题应去重，跨来源同标题必须保留"
    );
}

#[test]
fn cassette_replays_the_full_chain() {
    let cassette = Cassette::embedded().expect("内嵌夹具必须自洽");
    let pipeline = cassette.pipeline();
    let config = HeatConfig::load_embedded().expect("配置合法");

    let output = pipeline
        .build(
            cassette.window(),
            &config,
            Baseline::default(),
            &[],
            &[],
            usize::MAX,
        )
        .expect("全量构建");
    assert_eq!(output.raw_count, 6);
    assert_eq!(output.documents.len(), 6);
    assert_eq!(output.field, cassette.heatfield);
    assert_eq!(output.keywords, cassette.keywords);
    assert_eq!(output.skipped_undated, 0);
    assert_eq!(output.skipped_outside_window, 0);
    assert_eq!(output.source_counts.len(), 1);
    assert_eq!(output.source_counts[0].doc_count, 6);

    let collected = pipeline
        .collect(cassette.window().start_utc, 2)
        .expect("单步采集");
    assert_eq!(collected.len(), 2);
    let normalized = pipeline.normalize(&collected).expect("单步规范化");
    assert_eq!(normalized.len(), 2);
    let anchored = pipeline.anchor(&normalized).expect("单步锚定");
    assert_eq!(anchored.len(), 2);
    let keywords = pipeline
        .keywords(&anchored, cassette.window())
        .expect("单步关键词");
    assert_eq!(keywords, cassette.keywords);
}

#[test]
fn build_and_store_supplies_keyword_baseline_documents() {
    let cassette = Cassette::embedded().expect("内嵌夹具");
    let config = HeatConfig::load_embedded().expect("配置合法");
    let store = Store::open_in_memory().expect("内存库");

    let mut raw = cassette.items[0].clone();
    let mut normalized = cassette
        .normalizations
        .iter()
        .find(|record| record.raw_url == raw.url)
        .expect("原始条目的规范化记录")
        .normalized
        .clone();
    let mut anchored = cassette
        .anchored
        .iter()
        .find(|document| document.doc.id == normalized.id)
        .expect("规范化文档的锚定结果")
        .clone();
    let published_at = cassette.window().start_utc - Duration::hours(1);
    let history_url = format!("{}?pinfall-history=1", normalized.canonical_url);
    raw.url = history_url.clone();
    raw.published_at = Some(published_at);
    normalized.canonical_url = history_url;
    normalized.id = DocId::from_url(&normalized.canonical_url);
    normalized.published_at = Some(published_at);
    anchored.doc = normalized.clone();
    let history_id = normalized.id;
    store
        .save_documents(&[DocumentInput {
            raw: &raw,
            normalized: &normalized,
            anchored: &anchored,
        }])
        .expect("写入历史文档");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let pipeline = cassette
        .pipeline()
        .with_keyword_extractor(RecordingExtractor(seen.clone()))
        .with_heat_engine(NullEngine);
    let output = pipeline
        .build_and_store(
            &store,
            cassette.window(),
            &config,
            Baseline::default(),
            usize::MAX,
        )
        .expect("完整构建");

    assert!(
        output
            .documents
            .iter()
            .all(|document| document.anchored.doc.id != history_id)
    );
    let seen = seen.lock().expect("记录锁");
    assert!(seen.contains(&output.documents[0].anchored.doc.id));
    assert!(
        seen.contains(&history_id),
        "关键词阶段没有收到窗口前已入库的基线文档"
    );
}

fn assert_failed_build_restores_previous_commit(trigger_sql: &str, injected_error: &str) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-build-atomicity-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let cassette = Cassette::embedded().expect("内嵌夹具");
    let config = HeatConfig::load_embedded().expect("配置合法");

    let raw = cassette.items[0].clone();
    let normalized = cassette
        .normalizations
        .iter()
        .find(|record| record.raw_url == raw.url)
        .expect("原始条目的规范化记录")
        .normalized
        .clone();
    let anchored = cassette
        .anchored
        .iter()
        .find(|document| document.doc.id == normalized.id)
        .expect("规范化文档的锚定结果")
        .clone();
    let mut previous_normalized = normalized.clone();
    previous_normalized.title = "previous committed title".to_owned();
    let mut previous_anchored = anchored.clone();
    previous_anchored.doc = previous_normalized.clone();
    store
        .save_documents(&[DocumentInput {
            raw: &raw,
            normalized: &previous_normalized,
            anchored: &previous_anchored,
        }])
        .expect("写入旧文档");
    let meta = SnapshotMeta::new(canonical_digest(&config).expect("配置摘要"), Vec::new());
    store
        .save_snapshot(&cassette.heatfield, &meta)
        .expect("写入旧快照");
    let window = cassette.window();
    let mirror = dir.join("snapshots").join("pinfall.sqlite").join(format!(
        "snapshot-{}-{}-{}.json",
        window.granularity.slug(),
        window.start_utc.format("%Y%m%dT%H%M%SZ"),
        window.end_utc.format("%Y%m%dT%H%M%SZ")
    ));
    let previous_mirror = std::fs::read(&mirror).expect("读取旧镜像");

    rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .execute_batch(trigger_sql)
        .expect("安装故障触发器");
    let build_error = cassette
        .pipeline()
        .with_heat_engine(NullEngine)
        .build_and_store(&store, window, &config, Baseline::default(), usize::MAX)
        .expect_err("注入的提交失败必须向上报告");
    assert!(
        build_error.to_string().contains(injected_error),
        "必须保留注入的原始错误：{build_error}"
    );

    let document = store
        .document(&normalized.id)
        .expect("读取文档")
        .expect("旧文档必须仍存在");
    assert_eq!(document.normalized.title, "previous committed title");
    assert_eq!(
        store.snapshot(window).expect("读取快照").field,
        cassette.heatfield,
        "失败构建不得替换旧快照"
    );
    assert_eq!(
        std::fs::read(&mirror).expect("读取镜像"),
        previous_mirror,
        "失败构建不得替换旧镜像"
    );
    let run_id = rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .query_row("SELECT MAX(run_id) FROM runs", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("查询运行记录");
    let run = store
        .run(run_id)
        .expect("读取运行记录")
        .expect("运行记录必须存在");
    assert_eq!(run.status, RunStatus::Failed);
    assert!(
        run.error
            .as_deref()
            .is_some_and(|error| error.contains(injected_error)),
        "运行记录必须保留原始失败原因：{:?}",
        run.error
    );

    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn snapshot_failure_rolls_back_documents_snapshot_mirror_and_run() {
    assert_failed_build_restores_previous_commit(
        "CREATE TRIGGER fail_snapshot_update BEFORE UPDATE ON snapshots\n\
         BEGIN SELECT RAISE(ABORT, 'injected snapshot failure'); END;",
        "injected snapshot failure",
    );
}

#[test]
fn success_record_failure_rolls_back_documents_snapshot_mirror_and_run() {
    assert_failed_build_restores_previous_commit(
        "CREATE TRIGGER fail_success_update BEFORE UPDATE ON runs\n\
         WHEN NEW.status = 'succeeded'\n\
         BEGIN SELECT RAISE(ABORT, 'injected run failure'); END;",
        "injected run failure",
    );
}

#[test]
fn fail_run_failure_does_not_hide_the_original_build_error() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-build-fail-run-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let cassette = Cassette::embedded().expect("内嵌夹具");
    let config = HeatConfig::load_embedded().expect("配置合法");
    rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .execute_batch(
            "CREATE TRIGGER fail_success_update BEFORE UPDATE ON runs\n\
             WHEN NEW.status = 'succeeded'\n\
             BEGIN SELECT RAISE(ABORT, 'injected run failure'); END;\n\
             CREATE TRIGGER fail_failure_update BEFORE UPDATE ON runs\n\
             WHEN NEW.status = 'failed'\n\
             BEGIN SELECT RAISE(ABORT, 'injected fail_run failure'); END;",
        )
        .expect("安装双重故障");

    let error = cassette
        .pipeline()
        .with_heat_engine(NullEngine)
        .build_and_store(
            &store,
            cassette.window(),
            &config,
            Baseline::default(),
            usize::MAX,
        )
        .expect_err("构建与失败记录均故障时必须报错");
    assert!(
        error.to_string().contains("injected run failure"),
        "二次故障不得覆盖原始构建错误：{error}"
    );
    assert!(
        error.to_string().contains("injected fail_run failure"),
        "必须同时暴露 fail_run 错误：{error}"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cassette_rejects_a_different_window() {
    let cassette = Cassette::embedded().expect("夹具合法");
    let pipeline = cassette.pipeline();
    let config = HeatConfig::load_embedded().expect("配置合法");
    let other = Window::ending_at(
        Utc.with_ymd_and_hms(2026, 12, 12, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        pinfall_types::Granularity::Day,
    )
    .expect("合法窗口");
    let err = pipeline
        .build(&other, &config, Baseline::default(), &[], &[], usize::MAX)
        .expect_err("窗口不符必须报错");
    assert!(err.to_string().contains("离线夹具只包含窗口"), "{err}");
}

#[test]
fn build_with_missing_stage_is_not_a_silent_empty_run() {
    let cassette = Cassette::embedded().expect("夹具合法");
    let config = HeatConfig::load_embedded().expect("配置合法");
    let pipeline = Pipeline::new().with_source(NullSource);
    let err = pipeline
        .build(
            cassette.window(),
            &config,
            Baseline::default(),
            &[],
            &[],
            usize::MAX,
        )
        .expect_err("缺阶段必须报错");
    assert!(matches!(
        err,
        PipelineError::MissingStage {
            stage: Stage::Normalize
        }
    ));
}

fn day_window() -> Window {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("固定时刻");
    Window::new(
        start,
        start + Duration::days(1),
        pinfall_types::Granularity::Day,
    )
    .expect("合法窗口")
}

fn gdelt_pipeline(items: Arc<Mutex<Vec<RawItem>>>) -> Pipeline {
    Pipeline::new()
        .with_source(MutableSource {
            id: SourceId::new("gdelt.export").expect("合法来源"),
            items,
        })
        .with_normalizer(null_normalize)
        .with_anchorer(NullAnchorer)
        .with_keyword_extractor(NullExtractor)
        .with_heat_engine(NullEngine)
}

#[test]
fn second_build_merges_documents_collected_in_the_same_window() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-merge-window-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let window = day_window();
    let config = HeatConfig::load_embedded().expect("配置合法");
    let source = SourceId::new("gdelt.export").expect("合法来源");
    let items = Arc::new(Mutex::new(Vec::new()));
    let pipeline = gdelt_pipeline(items.clone());

    *items.lock().expect("条目锁") = vec![raw_item(
        &source,
        "https://news.example/first-batch",
        window.start_utc + Duration::hours(1),
    )];
    let first = pipeline
        .build_and_store(&store, &window, &config, Baseline::default(), usize::MAX)
        .expect("首次构建");
    assert_eq!(first.documents.len(), 1);

    *items.lock().expect("条目锁") = vec![raw_item(
        &source,
        "https://news.example/second-batch",
        window.start_utc + Duration::hours(20),
    )];
    let second = pipeline
        .build_and_store(&store, &window, &config, Baseline::default(), usize::MAX)
        .expect("二次构建");
    let urls: Vec<&str> = second
        .documents
        .iter()
        .map(|document| document.raw.url.as_str())
        .collect();
    assert_eq!(second.documents.len(), 2, "二次构建必须合并库内同窗口文档");
    assert!(urls.contains(&"https://news.example/first-batch"));
    assert!(urls.contains(&"https://news.example/second-batch"));
    let ids: Vec<DocId> = second
        .documents
        .iter()
        .map(|document| document.anchored.doc.id)
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted, "合并后的文档必须按 DocId 稳定排序");
    assert_eq!(
        store.documents_in_window(&window).expect("窗口文档").len(),
        2
    );

    let run_id: i64 = rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .query_row("SELECT MAX(run_id) FROM runs", [], |row| row.get(0))
        .expect("查询运行记录");
    let run = store
        .run(run_id)
        .expect("读取运行")
        .expect("运行记录必须存在");
    assert_eq!(run.documents, 2, "运行计数必须使用合并后的文档数");

    drop(store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn duplicate_doc_id_keeps_the_fresh_fetch_over_the_stored_document() {
    let store = Store::open_in_memory().expect("内存库");
    let window = day_window();
    let config = HeatConfig::load_embedded().expect("配置合法");
    let source = SourceId::new("gdelt.export").expect("合法来源");
    let url = "https://news.example/duplicate";
    let at = window.start_utc + Duration::hours(2);

    let mut stale = raw_item(&source, url, at);
    stale.title = "stale title".to_owned();
    let stale_normalized = null_normalize(&stale).expect("规范化旧条目");
    let stale_anchored = AnchoredDocument {
        doc: stale_normalized.clone(),
        places: Vec::new(),
    };
    store
        .save_documents(&[DocumentInput {
            raw: &stale,
            normalized: &stale_normalized,
            anchored: &stale_anchored,
        }])
        .expect("写入旧文档");

    let mut fresh = raw_item(&source, url, at);
    fresh.title = "fresh title".to_owned();
    let items = Arc::new(Mutex::new(vec![fresh]));
    let pipeline = gdelt_pipeline(items);

    let output = pipeline
        .build_and_store(&store, &window, &config, Baseline::default(), usize::MAX)
        .expect("构建");
    assert_eq!(output.documents.len(), 1, "同一 DocId 必须去重");
    assert_eq!(output.documents[0].normalized.title, "fresh title");
    let stored = store
        .document(&DocId::from_url(url))
        .expect("读取文档")
        .expect("文档必须存在");
    assert_eq!(
        stored.normalized.title, "fresh title",
        "同一 DocId 必须以本次抓取为准"
    );
}

#[test]
fn empty_store_build_keeps_existing_semantics() {
    let store = Store::open_in_memory().expect("内存库");
    let window = day_window();
    let config = HeatConfig::load_embedded().expect("配置合法");
    let pipeline = Pipeline::new()
        .with_source(NullSource)
        .with_normalizer(null_normalize)
        .with_anchorer(NullAnchorer)
        .with_keyword_extractor(NullExtractor)
        .with_heat_engine(NullEngine);

    let output = pipeline
        .build_and_store(&store, &window, &config, Baseline::default(), usize::MAX)
        .expect("空库构建");
    assert_eq!(output.raw_count, 0);
    assert!(output.documents.is_empty());
    assert!(output.field.cells.is_empty());
    let snapshot = store.snapshot(&window).expect("空库构建仍必须写入合法快照");
    assert!(snapshot.field.cells.is_empty());
    assert_eq!(
        store.documents_in_window(&window).expect("窗口文档").len(),
        0
    );
}

/// M6.2 并发采集：带不同延迟的来源，抓取顺序打乱后结果仍必须按注入顺序聚合。
struct DelayedSource {
    id: SourceId,
    delay: std::time::Duration,
    urls: Vec<String>,
}

impl Source for DelayedSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> pinfall_types::Result<Vec<RawItem>> {
        std::thread::sleep(self.delay);
        Ok(self
            .urls
            .iter()
            .take(limit)
            .map(|url| raw_item(&self.id, url, since + Duration::minutes(1)))
            .collect())
    }
}

fn delayed(id: &str, delay_ms: u64, url: &str) -> DelayedSource {
    DelayedSource {
        id: SourceId::new(id).expect("合法来源"),
        delay: std::time::Duration::from_millis(delay_ms),
        urls: vec![url.to_owned()],
    }
}

/// 慢源：用来验证全局截止不会等它，只等已经完成的来源。
struct SlowSource {
    id: SourceId,
    delay: std::time::Duration,
}

impl Source for SlowSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, _limit: usize) -> pinfall_types::Result<Vec<RawItem>> {
        std::thread::sleep(self.delay);
        Ok(vec![raw_item(
            &self.id,
            "https://news.example/too-late",
            since + Duration::minutes(1),
        )])
    }
}

#[test]
fn concurrency_keeps_source_order_and_counts() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");

    // 延迟递减：并发下完成顺序与注入顺序相反，正好检验聚合顺序。
    let build = |concurrency: usize| {
        Pipeline::new()
            .with_source(delayed("a.feed", 120, "https://news.example/a"))
            .with_source(delayed("b.feed", 90, "https://news.example/b"))
            .with_source(delayed("c.feed", 60, "https://news.example/c"))
            .with_source(delayed("d.feed", 30, "https://news.example/d"))
            .with_concurrency(concurrency)
    };

    let serial = build(1).collect(since, 100).expect("串行采集");
    let concurrent = build(4).collect(since, 100).expect("并发采集");

    let urls = |items: &[RawItem]| {
        items
            .iter()
            .map(|item| item.url.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        urls(&concurrent),
        urls(&serial),
        "并发只能改变抓取时刻，不能改变聚合顺序"
    );
    assert_eq!(
        urls(&serial),
        [
            "https://news.example/a",
            "https://news.example/b",
            "https://news.example/c",
            "https://news.example/d",
        ],
        "结果必须按注入顺序排列"
    );
}

#[test]
fn concurrency_preserves_per_source_status_and_limit() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");
    let window = Window::new(
        since,
        since + Duration::hours(1),
        pinfall_types::Granularity::Custom,
    )
    .expect("合法窗口");

    let pipeline = Pipeline::new()
        .with_source(delayed("a.feed", 10, "https://news.example/a"))
        .with_source(FailingSource)
        .with_source(delayed("c.feed", 10, "https://news.example/c"))
        .with_concurrency(3)
        .with_partial_sources(true);

    let output = pipeline.collect_window_details(&window, 2).expect("采集");
    assert_eq!(output.items.len(), 2, "limit 仍按聚合顺序截断");
    assert_eq!(
        output
            .items
            .iter()
            .map(|item| item.url.as_str())
            .collect::<Vec<_>>(),
        ["https://news.example/a", "https://news.example/c"]
    );
    let statuses = output.statuses;
    assert_eq!(statuses.len(), 3, "每个来源都要有一条状态");
    assert_eq!(statuses[0].source.as_str(), "a.feed");
    assert!(statuses[0].is_success());
    assert!(matches!(
        statuses[1].outcome,
        pinfall_pipeline::SourceOutcome::Failed { .. }
    ));
    assert_eq!(statuses[2].source.as_str(), "c.feed");
    assert!(statuses[2].is_success());
}

#[test]
fn global_deadline_keeps_completed_sources_and_marks_the_rest() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");

    let pipeline = Pipeline::new()
        .with_source(delayed("fast.feed", 0, "https://news.example/fast"))
        .with_source(SlowSource {
            id: SourceId::new("slow.feed").expect("合法来源"),
            delay: std::time::Duration::from_millis(800),
        })
        .with_concurrency(2)
        .with_collect_deadline(Some(std::time::Duration::from_millis(150)));

    let started = std::time::Instant::now();
    let output = pipeline
        .collect_details(100, move |source| source.fetch(since, 100))
        .expect("截止后仍有已完成来源");
    let elapsed = started.elapsed();

    assert!(
        elapsed < std::time::Duration::from_millis(600),
        "截止时间到点必须立刻返回，实际 {elapsed:?}"
    );
    assert_eq!(
        output
            .items
            .iter()
            .map(|item| item.url.as_str())
            .collect::<Vec<_>>(),
        ["https://news.example/fast"],
        "已完成的来源不能被静默丢掉"
    );
    assert!(output.statuses[0].is_success());
    assert_eq!(
        output.statuses[1].outcome,
        pinfall_pipeline::SourceOutcome::TimedOut,
        "未完成的来源必须记成超时"
    );
}

#[test]
fn deadline_without_any_completed_source_is_an_error() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");

    let pipeline = Pipeline::new()
        .with_source(SlowSource {
            id: SourceId::new("slow.a").expect("合法来源"),
            delay: std::time::Duration::from_millis(400),
        })
        .with_source(SlowSource {
            id: SourceId::new("slow.b").expect("合法来源"),
            delay: std::time::Duration::from_millis(400),
        })
        .with_concurrency(2)
        .with_partial_sources(true)
        .with_collect_deadline(Some(std::time::Duration::from_millis(50)));

    let error = pipeline
        .collect_details(10, move |source| source.fetch(since, 10))
        .expect_err("没有来源完成必须报错");
    assert!(
        matches!(
            error,
            PipelineError::NoSourceCompleted {
                total: 2,
                timed_out: 2,
                cancelled: 0
            }
        ),
        "{error}"
    );
}

#[test]
fn partial_all_failures_still_error() {
    let since = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 0, 0)
        .single()
        .expect("固定时刻");

    let error = Pipeline::new()
        .with_source(FailingSource)
        .with_source(FailingSource)
        .with_concurrency(2)
        .with_partial_sources(true)
        .collect(since, 10)
        .expect_err("全部来源失败必须报错，不能静默产出空结果");
    assert!(
        matches!(
            error,
            PipelineError::Stage {
                stage: Stage::Source,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn build_output_carries_source_statuses() {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 12, 30, 0)
        .single()
        .expect("固定时刻");
    let id = SourceId::new("window.only").expect("合法来源");
    let window = Window::new(
        at - Duration::minutes(30),
        at + Duration::minutes(30),
        pinfall_types::Granularity::Custom,
    )
    .expect("合法窗口");

    let pipeline = Pipeline::new()
        .with_source(FailingSource)
        .with_source(WindowOnlySource {
            item: raw_item(&id, "https://news.example/window", at),
        })
        .with_normalizer(null_normalize)
        .with_anchorer(NullAnchorer)
        .with_keyword_extractor(NullExtractor)
        .with_heat_engine(NullEngine)
        .with_concurrency(2)
        .with_partial_sources(true);

    let output = pipeline
        .build(
            &window,
            &HeatConfig::load_embedded().expect("配置合法"),
            Baseline::default(),
            &[],
            &[],
            usize::MAX,
        )
        .expect("单源失败不应中止构建");
    assert_eq!(output.source_statuses.len(), 2);
    assert!(matches!(
        output.source_statuses[0].outcome,
        pinfall_pipeline::SourceOutcome::Failed { .. }
    ));
    assert!(output.source_statuses[1].is_success());
    assert_eq!(output.documents.len(), 1);
}
