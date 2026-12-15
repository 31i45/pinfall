//! 金样端到端：离线夹具 → 五阶段 → 快照 → 读回，两次运行字节一致。

use std::path::PathBuf;

use pinfall_pipeline::Cassette;
use pinfall_store::{Store, StoreSettings};
use pinfall_types::{Baseline, HeatConfig, HeatFieldSource, canonical_digest, to_canonical_json};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-golden-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

#[test]
fn golden_pipeline_snapshot_is_byte_reproducible() {
    let dir = temp_dir("pipeline");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let cassette = Cassette::embedded().expect("内嵌夹具必须自洽");
    let pipeline = cassette.pipeline();
    let config = HeatConfig::load_embedded().expect("配置合法");

    let first = pipeline
        .build_and_store(
            &store,
            cassette.window(),
            &config,
            Baseline::default(),
            usize::MAX,
        )
        .expect("首次构建");
    let first_snapshot = store.snapshot(cassette.window()).expect("读取快照");
    let snapshot_file = dir
        .join("snapshots")
        .join("pinfall.sqlite")
        .join("snapshot-day-20261210T000000Z-20261211T000000Z.json");
    let first_bytes = std::fs::read(&snapshot_file).expect("快照文件");
    let expected = format!(
        "{}\n",
        to_canonical_json(&first.field).expect("canonical JSON")
    );
    assert_eq!(first_bytes, expected.as_bytes());
    assert_eq!(
        canonical_digest(&first.field).expect("摘要"),
        first_snapshot.digest
    );

    let second = pipeline
        .build_and_store(
            &store,
            cassette.window(),
            &config,
            Baseline::default(),
            usize::MAX,
        )
        .expect("二次构建");
    let second_snapshot = store.snapshot(cassette.window()).expect("读取快照");
    assert_eq!(first_snapshot.digest, second_snapshot.digest);
    assert_eq!(
        std::fs::read(&snapshot_file).expect("二次快照"),
        first_bytes
    );
    assert_eq!(
        to_canonical_json(&first.field).expect("首次 canonical"),
        to_canonical_json(&second.field).expect("二次 canonical")
    );
    let first_ids: Vec<_> = first
        .documents
        .iter()
        .map(|doc| doc.normalized.id)
        .collect();
    let second_ids: Vec<_> = second
        .documents
        .iter()
        .map(|doc| doc.normalized.id)
        .collect();
    assert_eq!(first_ids, second_ids, "同一历史窗口重建设必须文档集合一致");
    assert_eq!(first_ids.len(), second.documents.len());

    let loaded = store.load(cassette.window()).expect("读回热度场");
    assert_eq!(loaded, cassette.heatfield);
    assert_eq!(second.documents.len(), 6);

    let contributions = store
        .source_contributions(cassette.window())
        .expect("来源贡献");
    assert_eq!(contributions.len(), 1);
    assert_eq!(contributions[0].doc_count, 6);
    assert_eq!(contributions[0].share, 1.0);

    let settings = StoreSettings::current().expect("默认设置");
    assert_eq!(first_snapshot.algo_version, settings.algo_version);
    assert_eq!(first_snapshot.config_hash, settings.config_hash);

    let _ = std::fs::remove_dir_all(dir);
}
