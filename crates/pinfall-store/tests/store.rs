//! 存储层测试：迁移、原子快照、字节级复现、查询与运行记录。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
#[cfg(debug_assertions)]
use pinfall_store::set_after_mirror_hook_for_test;
use pinfall_store::{
    RunCounts, RunKind, RunStatus, SnapshotMeta, SourceCount, Store, StoreError, StoreSettings,
};
use pinfall_types::{
    AnchoredDocument, CountryCode, DocId, Granularity, HeatConfig, HeatField, HeatFieldSource,
    Lang, NormalizedDocument, PlaceId, RawItem, SourceId, Window, canonical_digest,
    to_canonical_json,
};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-store-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

fn top_level_files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .expect("读取临时目录")
        .map(|entry| entry.expect("目录条目"))
        .filter(|entry| entry.file_type().expect("文件类型").is_file())
        .map(|entry| {
            let path = entry.path();
            let bytes = std::fs::read(&path).expect("读取文件字节");
            (entry.file_name().to_string_lossy().into_owned(), bytes)
        })
        .collect()
}

fn top_level_modified(dir: &Path) -> BTreeMap<String, std::time::SystemTime> {
    std::fs::read_dir(dir)
        .expect("读取临时目录")
        .map(|entry| entry.expect("目录条目"))
        .filter(|entry| entry.file_type().expect("文件类型").is_file())
        .map(|entry| {
            let path = entry.path();
            let modified = std::fs::metadata(path)
                .expect("文件元数据")
                .modified()
                .expect("修改时间");
            (entry.file_name().to_string_lossy().into_owned(), modified)
        })
        .collect()
}

fn fixture_field() -> HeatField {
    serde_json::from_str(include_str!("../../../fixtures/heatfield.v3.sample.json"))
        .expect("示例热度场必须合法")
}

fn config_hash() -> String {
    canonical_digest(&HeatConfig::load_embedded().expect("内嵌配置合法")).expect("摘要")
}

fn mirror_path(dir: &Path, field: &HeatField) -> PathBuf {
    dir.join("snapshots").join("pinfall.sqlite").join(format!(
        "snapshot-{}-{}-{}.json",
        field.window.granularity.slug(),
        field.window.start_utc.format("%Y%m%dT%H%M%SZ"),
        field.window.end_utc.format("%Y%m%dT%H%M%SZ")
    ))
}

fn offline_source() -> SourceId {
    SourceId::new("offline").expect("合法来源")
}

#[test]
fn migrations_are_idempotent_and_reject_newer_databases() {
    let dir = temp_dir("migrate");
    let db = dir.join("pinfall.sqlite");
    {
        let store = Store::open(&db).expect("首次打开");
        assert_eq!(
            store.settings().algo_version,
            "heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0"
        );
    }
    Store::open(&db).expect("重复打开不应重复迁移");

    let conn = rusqlite::Connection::open(&db).expect("直连数据库");
    conn.execute(
        "INSERT INTO schema_migrations (version, applied_at) VALUES (99, 'future')",
        [],
    )
    .expect("写入未来版本");
    drop(conn);

    assert!(matches!(
        Store::open(&db),
        Err(StoreError::UnsupportedSchema {
            found: 99,
            supported: 2
        })
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn migration_adds_publisher_identity_columns_and_is_idempotent() {
    use rusqlite::OptionalExtension as _;

    let dir = temp_dir("migrate-v2");
    let db = dir.join("pinfall.sqlite");
    {
        Store::open(&db).expect("首次打开会执行 v2 迁移");
    }
    Store::open(&db).expect("重复打开不得重复迁移");

    let conn = rusqlite::Connection::open(&db).expect("直连数据库");
    let version: u32 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("迁移版本");
    assert_eq!(version, 2);
    let columns: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA table_info(documents)")
            .expect("读取列信息");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .expect("列名");
        rows.map(|row| row.expect("列行")).collect()
    };
    assert!(columns.contains(&"publisher_id".to_owned()), "{columns:?}");
    assert!(columns.contains(&"time_quality".to_owned()), "{columns:?}");
    let index: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'documents_by_publisher'",
            [],
            |row| row.get(0),
        )
        .optional()
        .expect("查询索引");
    assert_eq!(index.as_deref(), Some("documents_by_publisher"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn document_published_at_is_frozen_on_first_seen() {
    let dir = temp_dir("first-seen");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let source = offline_source();
    let first_at = Utc
        .with_ymd_and_hms(2026, 12, 10, 8, 0, 0)
        .single()
        .expect("固定时刻");
    let second_at = first_at + chrono::Duration::hours(3);

    for at in [first_at, second_at] {
        let document = coverage_document(&source, "https://example.com/frozen", at);
        store
            .save_documents(&[pinfall_store::DocumentInput {
                raw: &document.0,
                normalized: &document.1,
                anchored: &document.2,
            }])
            .expect("写入文档");
    }

    let id = DocId::from_url("https://example.com/frozen");
    let stored = store.document(&id).expect("读取").expect("文档存在");
    assert_eq!(stored.normalized.published_at, Some(first_at));
    assert_eq!(
        stored.normalized.time_quality,
        pinfall_types::TimeQuality::PreciselyPublished
    );
    let window = Window::new(
        first_at,
        first_at + chrono::Duration::hours(1),
        Granularity::Custom,
    )
    .expect("窗口");
    assert_eq!(
        store.documents_in_window(&window).expect("窗口文档").len(),
        1
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_documents_are_excluded_from_window_queries_but_remain_readable() {
    let dir = temp_dir("legacy");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let at = Utc
        .with_ymd_and_hms(2026, 12, 10, 8, 0, 0)
        .single()
        .expect("固定时刻");
    let mut document = coverage_document(&offline_source(), "https://example.com/legacy", at);
    // 模拟迁移前的 legacy 行：没有 publisher_id。
    document.1.publisher = None;
    store
        .save_documents(&[pinfall_store::DocumentInput {
            raw: &document.0,
            normalized: &document.1,
            anchored: &document.2,
        }])
        .expect("写入 legacy 文档");

    let window = Window::new(
        at - chrono::Duration::hours(1),
        at + chrono::Duration::hours(1),
        Granularity::Custom,
    )
    .expect("窗口");
    assert!(
        store.documents_in_window(&window).expect("查询").is_empty(),
        "legacy 行不得进入构建与基线"
    );
    assert!(
        store
            .document(&DocId::from_url("https://example.com/legacy"))
            .expect("按 ID 读取")
            .is_some(),
        "legacy 行仍可按 ID 读取"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn snapshot_write_is_atomic_and_byte_reproducible() {
    let dir = temp_dir("snapshot");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let field = fixture_field();
    let meta = SnapshotMeta::new(
        config_hash(),
        vec![SourceCount {
            source: offline_source(),
            doc_count: 3,
        }],
    );

    let first = store.save_snapshot(&field, &meta).expect("首次保存");
    let file = dir
        .join("snapshots")
        .join("pinfall.sqlite")
        .join("snapshot-day-20261210T000000Z-20261211T000000Z.json");
    let first_bytes = std::fs::read(&file).expect("快照文件必须存在");
    assert!(first_bytes.ends_with(b"\n"));
    assert_eq!(
        &first_bytes[..first_bytes.len() - 1],
        to_canonical_json(&field)
            .expect("canonical JSON")
            .as_bytes()
    );

    let loaded = store
        .load(&field.window)
        .expect("HeatFieldSource 读取必须通过版本校验");
    assert_eq!(loaded, field);

    let second = store.save_snapshot(&field, &meta).expect("重复保存");
    assert_eq!(first.digest, second.digest);
    assert_eq!(
        std::fs::read(&file).expect("再次读取"),
        first_bytes,
        "两次写入必须字节一致"
    );
    assert_eq!(
        store.snapshot(&field.window).expect("读取").digest,
        first.digest
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stored_at_reports_the_last_successful_write_only() {
    let dir = temp_dir("stored-at");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let field = fixture_field();
    let before = Utc::now();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    store.save_snapshot(&field, &meta).expect("保存快照");

    let stored_at = store
        .stored_at(&field.window)
        .expect("读取写入时刻")
        .expect("已保存窗口必须有 stored_at");
    assert!(stored_at >= before, "stored_at 不得早于保存时刻");
    assert!(stored_at <= Utc::now(), "stored_at 不得晚于读取时刻");

    // 没有快照的窗口必须返回 None，而不是拿窗口结束时刻冒充。
    let other = Window::ending_at(
        field.window.end_utc - chrono::Duration::days(1),
        Granularity::Day,
    )
    .expect("合法窗口");
    assert_eq!(store.stored_at(&other).expect("读取"), None);

    // 只读副本同样能读到这一列。
    let reopened = Store::open_read_only(&db).expect("只读打开");
    assert_eq!(
        reopened.stored_at(&field.window).expect("只读读取"),
        Some(stored_at)
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn read_only_open_preserves_database_bytes_and_sidecars() {
    let dir = temp_dir("read-only");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    {
        let store = Store::open(&db).expect("写入测试库");
        store.save_snapshot(&field, &meta).expect("保存快照");
    }
    // 强制从 DELETE 日志开始：若读取路径错误地请求 WAL，会改变头字节并生成 sidecar。
    rusqlite::Connection::open(&db)
        .expect("直连测试库")
        .execute_batch("PRAGMA journal_mode = DELETE;")
        .expect("切换 DELETE 日志");

    let before = top_level_files(&dir);
    let modified = std::fs::metadata(&db)
        .expect("数据库元数据")
        .modified()
        .expect("修改时间");
    let original_permissions = std::fs::metadata(&db).expect("数据库元数据").permissions();
    let mut read_only_permissions = original_permissions.clone();
    read_only_permissions.set_readonly(true);
    std::fs::set_permissions(&db, read_only_permissions).expect("设置只读权限");

    {
        let store = Store::open_read_only(&db).expect("只读文件必须可打开");
        assert_eq!(store.load(&field.window).expect("只读加载"), field);
        assert!(
            store.save_snapshot(&field, &meta).is_err(),
            "只读句柄不得写入快照"
        );
        assert_eq!(top_level_files(&dir), before, "读取不得生成 WAL/SHM");
        assert_eq!(
            std::fs::metadata(&db)
                .expect("数据库元数据")
                .modified()
                .expect("修改时间"),
            modified,
            "读取不得修改数据库文件"
        );
    }
    assert_eq!(top_level_files(&dir), before);

    std::fs::set_permissions(&db, original_permissions).expect("恢复临时文件权限");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn read_only_open_preserves_persistent_wal_sidecars_and_special_path() {
    let dir = temp_dir("read-only-wal");
    let db = dir.join("pinfall # % 中文.sqlite");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    {
        let store = Store::open(&db).expect("写入测试库");
        store.save_snapshot(&field, &meta).expect("保存快照");
    }
    let conn = rusqlite::Connection::open(&db).expect("直连 WAL 测试库");
    conn.execute_batch("PRAGMA journal_mode = WAL;")
        .expect("WAL 模式");
    let mut persist = 1;
    conn.file_control(
        None::<&str>,
        rusqlite::FileControl::PersistWal(&mut persist),
    )
    .expect("保留 WAL sidecar");
    let second_window = pinfall_types::Window::ending_at(
        field.window.end_utc + chrono::Duration::days(1),
        pinfall_types::Granularity::Day,
    )
    .expect("第二日窗口");
    let second_field = HeatField::empty(
        second_window,
        field.algo_version.clone(),
        field.generated_at,
    );
    {
        let store = Store::open(&db).expect("写入第二窗口");
        store
            .save_snapshot(&second_field, &meta)
            .expect("第二窗口先只提交到 WAL");
    }
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let mut shm = db.as_os_str().to_owned();
    shm.push("-shm");
    assert!(std::fs::metadata(&wal).expect("WAL 元数据").len() > 0);
    assert!(PathBuf::from(wal).exists());
    assert!(PathBuf::from(shm).exists());
    let before = top_level_files(&dir);
    let before_modified = top_level_modified(&dir);
    std::thread::sleep(std::time::Duration::from_millis(50));

    {
        let store = Store::open_read_only(&db).expect("特殊字符 WAL 文件必须可只读打开");
        assert_eq!(store.load(&field.window).expect("只读加载"), field);
        assert_eq!(
            store.load(&second_field.window).expect("读取 WAL 第二窗口"),
            second_field
        );
        assert!(store.save_snapshot(&field, &meta).is_err());
    }
    assert_eq!(top_level_files(&dir), before, "WAL/SHM 字节不得改变");
    assert_eq!(
        top_level_modified(&dir),
        before_modified,
        "WAL/SHM 修改时间也不得改变"
    );

    drop(conn);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn read_only_open_does_not_create_a_missing_database() {
    let dir = temp_dir("read-only-missing");
    let db = dir.join("missing.sqlite");
    assert!(Store::open_read_only(&db).is_err());
    assert!(!db.exists());
    assert!(top_level_files(&dir).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(debug_assertions)]
#[test]
fn read_only_copy_is_removed_on_drop() {
    let dir = temp_dir("read-only-cleanup");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    {
        let store = Store::open(&db).expect("写入测试库");
        store.save_snapshot(&field, &meta).expect("保存快照");
    }

    let store = Store::open_read_only(&db).expect("打开只读副本");
    let copy_dir = store
        .read_only_copy_dir_for_test()
        .expect("只读句柄必须拥有副本目录")
        .to_path_buf();
    assert!(copy_dir.exists());
    assert_ne!(copy_dir, dir);
    drop(store);
    assert!(!copy_dir.exists(), "正常关闭必须删除数据库副本");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn load_rejects_algo_version_mismatch() {
    let dir = temp_dir("version");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    {
        let store = Store::open(&db).expect("打开存储");
        let meta = SnapshotMeta::new(config_hash(), Vec::new());
        store.save_snapshot(&field, &meta).expect("保存");
    }

    let mut settings = StoreSettings::current().expect("默认设置");
    settings.algo_version = "heat-9.9.9+geo-9.9.9+kw-9.9.9".to_owned();
    let store = Store::open_with(&db, settings).expect("以旧版本打开");
    let err = store.load(&field.window).expect_err("版本不符必须报错");
    assert!(err.to_string().contains("存储层"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn snapshot_rejects_stale_algo_version_and_config_hash() {
    let dir = temp_dir("snapshot-version");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    {
        let store = Store::open(&db).expect("打开存储");
        store
            .save_snapshot(&field, &SnapshotMeta::new(config_hash(), Vec::new()))
            .expect("保存");
    }

    let mut settings = StoreSettings::current().expect("默认设置");
    settings.algo_version = "heat-9.9.9+geo-9.9.9+kw-9.9.9".to_owned();
    let store = Store::open_with(&db, settings).expect("以旧版本打开");
    assert!(matches!(
        store.snapshot(&field.window),
        Err(StoreError::AlgoVersionMismatch { .. })
    ));
    assert!(matches!(
        store.snapshots(),
        Err(StoreError::AlgoVersionMismatch { .. })
    ));

    let mut settings = StoreSettings::current().expect("默认设置");
    settings.config_hash = "stale-config-hash".to_owned();
    let store = Store::open_with(&db, settings).expect("以旧配置打开");
    assert!(matches!(
        store.snapshot(&field.window),
        Err(StoreError::ConfigHashMismatch { .. })
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn snapshot_columns_must_match_the_embedded_json() {
    let dir = temp_dir("snapshot-columns");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    {
        let store = Store::open(&db).expect("打开存储");
        store
            .save_snapshot(&field, &SnapshotMeta::new(config_hash(), Vec::new()))
            .expect("保存");
    }

    {
        let conn = rusqlite::Connection::open(&db).expect("直连数据库");
        conn.execute("UPDATE snapshots SET heatfield_schema = 2", [])
            .expect("篡改 schema 列");
    }
    let store = Store::open(&db).expect("打开存储");
    let error = store
        .snapshot(&field.window)
        .expect_err("列与 JSON 不符必须显式失败");
    assert!(
        matches!(
            error,
            StoreError::SnapshotColumnMismatch {
                column: "heatfield_schema",
                ..
            }
        ),
        "{error}"
    );
    drop(store);

    {
        let conn = rusqlite::Connection::open(&db).expect("直连数据库");
        conn.execute(
            "UPDATE snapshots SET heatfield_schema = 3, generated_at = '2026-12-11T00:00:01.000000000Z'",
            [],
        )
        .expect("篡改时间列");
    }
    let store = Store::open(&db).expect("打开存储");
    let error = store
        .snapshot(&field.window)
        .expect_err("时间列与 JSON 不符必须显式失败");
    assert!(
        matches!(
            error,
            StoreError::SnapshotColumnMismatch {
                column: "generated_at",
                ..
            }
        ),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diff_history_and_source_contributions_are_typed() {
    let dir = temp_dir("query");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let offline = offline_source();
    let mirror = SourceId::new("mirror").expect("合法来源");
    let meta = SnapshotMeta::new(
        config_hash(),
        vec![
            SourceCount {
                source: offline.clone(),
                doc_count: 3,
            },
            SourceCount {
                source: mirror.clone(),
                doc_count: 1,
            },
        ],
    );

    let before = fixture_field();
    store.save_snapshot(&before, &meta).expect("保存前窗口");

    let after_window = Window::ending_at(
        Utc.with_ymd_and_hms(2026, 12, 12, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        before.window.granularity,
    )
    .expect("合法窗口");
    let mut after = before.clone();
    after.window = after_window.clone();
    let london = PlaceId::City(pinfall_types::CityId::new(2643743).expect("合法城市"));
    after.cells.retain(|cell| cell.place != london);
    let ukraine = PlaceId::Country(CountryCode::new("UA").expect("合法国家"));
    let cell = after
        .cells
        .iter_mut()
        .find(|cell| cell.place == ukraine)
        .expect("乌克兰必须存在");
    cell.breakdown.velocity_z = 3.83;
    store.save_snapshot(&after, &meta).expect("保存后窗口");

    let diff = store
        .window_diff(&before.window, &after.window, 5)
        .expect("窗口差异");
    assert!(diff.added.is_empty());
    assert_eq!(diff.removed.len(), 1);
    assert_eq!(diff.removed[0].place, london);
    assert_eq!(diff.heated.len(), 1);
    assert_eq!(diff.heated[0].place, ukraine);
    assert!((diff.heated[0].velocity_z_delta - 2.0).abs() < 1e-4);
    assert!(diff.cooled.is_empty());

    let tokyo = PlaceId::City(pinfall_types::CityId::new(1850147).expect("合法城市"));
    let history = store.place_history(&tokyo).expect("地点历史");
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].window, before.window);

    let contributions = store
        .source_contributions(&before.window)
        .expect("来源贡献");
    assert_eq!(contributions.len(), 2);
    assert_eq!(contributions[0].source, offline);
    assert_eq!(contributions[0].doc_count, 3);
    assert!((contributions[0].share - 0.75).abs() < 1e-4);
    assert_eq!(contributions[1].share, 0.25);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn documents_and_runs_roundtrip() {
    let dir = temp_dir("documents");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let window = fixture_field().window;

    let document = |url: &str, title: &str, published_at: chrono::DateTime<Utc>| {
        let normalized = NormalizedDocument {
            id: DocId::from_url(url),
            source: offline_source(),
            publisher: pinfall_types::PublisherId::from_url_str(url),
            canonical_url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: Some(published_at),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            fetched_at: published_at,
            lang: Lang::En,
            geo_hints: Vec::new(),
        };
        let raw = RawItem {
            source: normalized.source.clone(),
            publisher: normalized.publisher.clone(),
            url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: Some(published_at),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            lang_hint: Some(Lang::En),
            fetched_at: published_at,
            geo_hints: Vec::new(),
        };
        (
            raw,
            normalized.clone(),
            AnchoredDocument {
                doc: normalized,
                places: Vec::new(),
            },
        )
    };

    let first = document(
        "https://example.com/a",
        "A",
        Utc.with_ymd_and_hms(2026, 12, 10, 8, 0, 0)
            .single()
            .expect("时刻"),
    );
    let second = document(
        "https://example.com/b",
        "B",
        Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0)
            .single()
            .expect("时刻"),
    );
    let inputs = [
        pinfall_store::DocumentInput {
            raw: &first.0,
            normalized: &first.1,
            anchored: &first.2,
        },
        pinfall_store::DocumentInput {
            raw: &second.0,
            normalized: &second.1,
            anchored: &second.2,
        },
    ];
    assert_eq!(store.save_documents(&inputs).expect("写入文档"), 2);

    let stored = store.documents_in_window(&window).expect("窗口文档");
    assert_eq!(stored.len(), 2);
    let one = store
        .document(&first.1.id)
        .expect("按 ID 查询")
        .expect("必须存在");
    assert_eq!(one.normalized.title, "A");

    let run = store
        .start_run(RunKind::Build, Some(&window))
        .expect("开始运行");
    store
        .finish_run(
            run,
            RunCounts {
                documents: 2,
                places: 0,
                keywords: 0,
            },
        )
        .expect("结束运行");
    let record = store.run(run).expect("读取运行").expect("必须存在");
    assert_eq!(record.status, RunStatus::Succeeded);
    assert_eq!(record.documents, 2);
    assert_eq!(record.window.as_ref(), Some(&window));

    let failed = store.start_run(RunKind::Collect, None).expect("开始运行");
    store.fail_run(failed, "网络失败").expect("记录失败");
    let record = store.run(failed).expect("读取运行").expect("必须存在");
    assert_eq!(record.status, RunStatus::Failed);
    assert_eq!(record.error.as_deref(), Some("网络失败"));

    let _ = std::fs::remove_dir_all(dir);
}

fn coverage_document(
    source: &SourceId,
    url: &str,
    published_at: chrono::DateTime<Utc>,
) -> (RawItem, NormalizedDocument, AnchoredDocument) {
    let normalized = NormalizedDocument {
        id: DocId::from_url(url),
        source: source.clone(),
        publisher: pinfall_types::PublisherId::from_url_str(url),
        canonical_url: url.to_owned(),
        title: url.to_owned(),
        summary: None,
        published_at: Some(published_at),
        time_quality: pinfall_types::TimeQuality::PreciselyPublished,
        fetched_at: published_at,
        lang: Lang::En,
        geo_hints: Vec::new(),
    };
    let raw = RawItem {
        source: source.clone(),
        publisher: normalized.publisher.clone(),
        url: url.to_owned(),
        title: url.to_owned(),
        summary: None,
        published_at: Some(published_at),
        time_quality: pinfall_types::TimeQuality::PreciselyPublished,
        lang_hint: Some(Lang::En),
        fetched_at: published_at,
        geo_hints: Vec::new(),
    };
    let anchored = AnchoredDocument {
        doc: normalized.clone(),
        places: Vec::new(),
    };
    (raw, normalized, anchored)
}

fn save_coverage_documents(
    store: &Store,
    documents: &[(RawItem, NormalizedDocument, AnchoredDocument)],
) {
    let inputs: Vec<pinfall_store::DocumentInput<'_>> = documents
        .iter()
        .map(|(raw, normalized, anchored)| pinfall_store::DocumentInput {
            raw,
            normalized,
            anchored,
        })
        .collect();
    store.save_documents(&inputs).expect("写入文档");
}

#[test]
fn coverage_counts_documents_sources_and_gdelt_batches() {
    let dir = temp_dir("coverage");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let base = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("基准时刻");
    let window =
        Window::new(base, base + chrono::Duration::days(1), Granularity::Day).expect("合法窗口");
    let gdelt = SourceId::new("gdelt.export").expect("合法来源");
    let offline = offline_source();

    save_coverage_documents(
        &store,
        &[
            coverage_document(
                &gdelt,
                "https://example.com/a",
                base + chrono::Duration::minutes(1),
            ),
            coverage_document(
                &gdelt,
                "https://example.com/b",
                base + chrono::Duration::minutes(16),
            ),
            coverage_document(
                &gdelt,
                "https://example.com/c",
                base + chrono::Duration::minutes(20),
            ),
            coverage_document(
                &gdelt,
                "https://example.com/fractional",
                base + chrono::Duration::milliseconds(900),
            ),
            coverage_document(
                &offline,
                "https://example.com/latest",
                base + chrono::Duration::hours(23) + chrono::Duration::minutes(59),
            ),
            coverage_document(
                &offline,
                "https://example.com/at-end",
                base + chrono::Duration::days(1),
            ),
            coverage_document(
                &offline,
                "https://example.com/before",
                base - chrono::Duration::minutes(1),
            ),
        ],
    );

    let coverage = store.coverage(&window).expect("覆盖摘要");
    assert_eq!(coverage.window, window);
    assert_eq!(coverage.documents, 5, "窗口右边界必须不含，窗口前必须排除");
    assert_eq!(coverage.distinct_sources, 2);
    assert_eq!(
        coverage.earliest_published_at,
        Some(base + chrono::Duration::milliseconds(900)),
        "小数秒发布时间必须按原始值比较"
    );
    assert_eq!(
        coverage.latest_published_at,
        Some(base + chrono::Duration::hours(23) + chrono::Duration::minutes(59))
    );
    assert_eq!(coverage.gdelt_batches_observed, 2, "15 分钟桶必须去重");
    assert_eq!(coverage.gdelt_batches_expected, Some(96));
    assert!(
        coverage.is_partial(),
        "24 小时窗口只采到 2 个批次必须标记部分覆盖"
    );
    assert_eq!(
        HeatFieldSource::coverage(&store, &window)
            .expect("trait 覆盖摘要")
            .map(|coverage| coverage.documents),
        Some(5)
    );

    let half_hour = Window::new(
        base + chrono::Duration::hours(2),
        base + chrono::Duration::hours(2) + chrono::Duration::minutes(30),
        Granularity::Custom,
    )
    .expect("半小时窗口");
    save_coverage_documents(
        &store,
        &[
            coverage_document(
                &gdelt,
                "https://example.com/half-1",
                half_hour.start_utc + chrono::Duration::minutes(1),
            ),
            coverage_document(
                &gdelt,
                "https://example.com/half-2",
                half_hour.start_utc + chrono::Duration::minutes(16),
            ),
        ],
    );
    let coverage = store.coverage(&half_hour).expect("半小时覆盖摘要");
    assert_eq!(coverage.documents, 2);
    assert_eq!(coverage.gdelt_batches_observed, 2);
    assert_eq!(coverage.gdelt_batches_expected, Some(2));
    assert!(
        !coverage.is_partial(),
        "已采批次数达到应有批次数时不得标记部分覆盖"
    );

    let offline_only = Window::new(
        base + chrono::Duration::hours(3),
        base + chrono::Duration::hours(4),
        Granularity::Custom,
    )
    .expect("一小时窗口");
    save_coverage_documents(
        &store,
        &[coverage_document(
            &offline,
            "https://example.com/offline-only",
            offline_only.start_utc + chrono::Duration::minutes(30),
        )],
    );
    let coverage = store.coverage(&offline_only).expect("无 GDELT 覆盖摘要");
    assert_eq!(coverage.documents, 1);
    assert_eq!(coverage.gdelt_batches_observed, 0);
    assert_eq!(
        coverage.gdelt_batches_expected, None,
        "没有 GDELT 文档时应有批次数不可判定"
    );
    assert!(!coverage.is_partial());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn coverage_of_an_empty_database_is_unknown() {
    let store = Store::open_in_memory().expect("内存库");
    let base = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("基准时刻");
    let window =
        Window::new(base, base + chrono::Duration::days(1), Granularity::Day).expect("合法窗口");

    let coverage = store.coverage(&window).expect("空库覆盖摘要");
    assert_eq!(coverage.window, window);
    assert_eq!(coverage.documents, 0);
    assert_eq!(coverage.distinct_sources, 0);
    assert_eq!(coverage.earliest_published_at, None);
    assert_eq!(coverage.latest_published_at, None);
    assert_eq!(coverage.gdelt_batches_observed, 0);
    assert_eq!(coverage.gdelt_batches_expected, None);
    assert!(!coverage.is_partial());
}

#[test]
fn fractional_custom_windows_do_not_overwrite_each_other() {
    let dir = temp_dir("fractional-windows");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let base = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("基准时刻");
    let first_window = Window::new(
        base + chrono::Duration::milliseconds(100),
        base + chrono::Duration::milliseconds(1100),
        Granularity::Custom,
    )
    .expect("首个小数秒窗口");
    let second_window = Window::new(
        base + chrono::Duration::milliseconds(200),
        base + chrono::Duration::milliseconds(1200),
        Granularity::Custom,
    )
    .expect("第二个小数秒窗口");
    let whole_window = Window::new(
        base,
        base + chrono::Duration::seconds(1),
        Granularity::Custom,
    )
    .expect("同秒整秒窗口");
    let mut first = fixture_field();
    first.window = first_window.clone();
    first.generated_at = first_window.end_utc;
    let mut second = first.clone();
    second.window = second_window.clone();
    second.generated_at = second_window.end_utc;
    let mut whole = first.clone();
    whole.window = whole_window.clone();
    whole.generated_at = whole_window.end_utc;
    let meta = SnapshotMeta::new(config_hash(), Vec::new());

    store.save_snapshot(&second, &meta).expect("逆序保存次窗口");
    store.save_snapshot(&first, &meta).expect("逆序保存首窗口");
    store
        .save_snapshot(&whole, &meta)
        .expect("最后保存整秒窗口");

    assert_eq!(
        store.windows().expect("窗口列表"),
        vec![
            whole_window.clone(),
            first_window.clone(),
            second_window.clone()
        ]
    );
    assert_eq!(
        store.snapshot(&whole_window).expect("读取整秒窗口").field,
        whole
    );
    assert_eq!(
        store.snapshot(&first_window).expect("读取首窗口").field,
        first
    );
    assert_eq!(
        store.snapshot(&second_window).expect("读取第二窗口").field,
        second
    );
    let mirror_count = std::fs::read_dir(dir.join("snapshots/pinfall.sqlite"))
        .expect("读取镜像目录")
        .filter(|entry| {
            entry
                .as_ref()
                .expect("目录条目")
                .file_name()
                .to_string_lossy()
                .starts_with("snapshot-")
        })
        .count();
    assert_eq!(mirror_count, 3, "同秒内不同窗口不得共用镜像文件");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn fractional_document_boundaries_are_not_truncated() {
    let dir = temp_dir("fractional-documents");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let base = Utc
        .with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
        .single()
        .expect("基准时刻");
    let window = Window::new(
        base + chrono::Duration::milliseconds(500),
        base + chrono::Duration::milliseconds(1500),
        Granularity::Custom,
    )
    .expect("小数秒查询窗口");
    let document = |url: &str, millis: i64| {
        let published_at = base + chrono::Duration::milliseconds(millis);
        let normalized = NormalizedDocument {
            id: DocId::from_url(url),
            source: offline_source(),
            publisher: pinfall_types::PublisherId::from_url_str(url),
            canonical_url: url.to_owned(),
            title: url.to_owned(),
            summary: None,
            published_at: Some(published_at),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            fetched_at: published_at,
            lang: Lang::En,
            geo_hints: Vec::new(),
        };
        let raw = RawItem {
            source: normalized.source.clone(),
            publisher: normalized.publisher.clone(),
            url: url.to_owned(),
            title: normalized.title.clone(),
            summary: None,
            published_at: Some(published_at),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            lang_hint: Some(Lang::En),
            fetched_at: published_at,
            geo_hints: Vec::new(),
        };
        let anchored = AnchoredDocument {
            doc: normalized.clone(),
            places: Vec::new(),
        };
        (raw, normalized, anchored)
    };
    let documents = [
        document("https://example.com/legacy-before", 0),
        document("https://example.com/before", 100),
        document("https://example.com/at-start", 500),
        document("https://example.com/inside", 700),
        document("https://example.com/legacy-inside", 1000),
        document("https://example.com/at-end", 1500),
        document("https://example.com/legacy-after", 2000),
        document("https://example.com/legacy-fractional-inside", 800),
        document("https://example.com/legacy-fractional-after", 1700),
    ];
    let inputs: Vec<_> = documents
        .iter()
        .map(|(raw, normalized, anchored)| pinfall_store::DocumentInput {
            raw,
            normalized,
            anchored,
        })
        .collect();
    store.save_documents(&inputs).expect("写入文档");

    let conn = rusqlite::Connection::open(&db).expect("直接写入旧格式时间");
    for (index, legacy) in [
        (0, "2026-12-10T00:00:00Z"),
        (4, "2026-12-10T00:00:01Z"),
        (6, "2026-12-10T00:00:02Z"),
        (7, "2026-12-10T00:00:00Z"),
        (8, "2026-12-10T00:00:01Z"),
    ] {
        let changed = conn
            .execute(
                "UPDATE documents SET published_at = ?1 WHERE doc_id = ?2",
                rusqlite::params![legacy, documents[index].1.id.to_hex()],
            )
            .expect("模拟 schema v1 旧行");
        assert_eq!(changed, 1);
    }
    drop(conn);

    let stored = store.documents_in_window(&window).expect("读取窗口文档");
    let ids: Vec<_> = stored.iter().map(|doc| doc.normalized.id).collect();
    let mut expected = vec![
        documents[2].1.id,
        documents[3].1.id,
        documents[4].1.id,
        documents[7].1.id,
    ];
    expected.sort();
    assert_eq!(
        ids, expected,
        "旧整秒行和新小数秒行必须共同遵守 [start, end)：含起点与秒内旧行，排除起点前和终点"
    );

    let whole_window = Window::new(
        base,
        base + chrono::Duration::seconds(1),
        Granularity::Custom,
    )
    .expect("整秒查询窗口");
    let stored = store
        .documents_in_window(&whole_window)
        .expect("读取整秒窗口");
    let ids: Vec<_> = stored.iter().map(|doc| doc.normalized.id).collect();
    let mut expected = vec![
        documents[0].1.id,
        documents[1].1.id,
        documents[2].1.id,
        documents[3].1.id,
        documents[7].1.id,
    ];
    expected.sort();
    assert_eq!(ids, expected, "整秒起点必须包含旧行，整秒终点必须排除旧行");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[cfg(debug_assertions)]
fn crash_after_mirror_rename_restores_previous_database_commit() {
    let dir = temp_dir("crash-previous");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    store.save_snapshot(&field, &meta).expect("写入旧提交");
    let mirror = mirror_path(&dir, &field);
    let previous_mirror = std::fs::read(&mirror).expect("读取旧镜像");
    let mut replacement = field.clone();
    replacement.generated_at += chrono::Duration::hours(1);
    let replacement_mirror = format!(
        "{}\n",
        to_canonical_json(&replacement).expect("新快照 canonical")
    );
    let run_id = store
        .start_run(RunKind::Build, Some(&field.window))
        .expect("开始构建");
    set_after_mirror_hook_for_test(Some(Box::new(|| {
        panic!("injected crash after mirror rename");
    })));
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        store.save_build(run_id, &[], &replacement, &meta, RunCounts::default())
    }));
    assert!(crashed.is_err(), "必须注入镜像后的崩溃");
    drop(store);
    assert_eq!(
        std::fs::read(&mirror).expect("崩溃后的镜像"),
        replacement_mirror.as_bytes(),
        "故障点必须位于新镜像 rename 之后"
    );

    let recovered = Store::open(&db).expect("重开时必须恢复");
    assert_eq!(
        std::fs::read(&mirror).expect("恢复后的镜像"),
        previous_mirror,
        "数据库未提交时镜像必须恢复为旧 canonical 字节"
    );
    assert_eq!(
        recovered.snapshot(&field.window).expect("读取旧快照").field,
        field
    );
    let run = recovered
        .run(run_id)
        .expect("读取运行")
        .expect("运行必须存在");
    assert_eq!(run.status, RunStatus::Failed);
    assert!(
        run.error
            .as_deref()
            .is_some_and(|error| error.contains("中断")),
        "崩溃运行必须留下明确失败原因：{:?}",
        run.error
    );
    drop(recovered);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[cfg(debug_assertions)]
fn crash_after_first_mirror_rename_removes_orphan_on_reopen() {
    let dir = temp_dir("crash-first");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    let run_id = store
        .start_run(RunKind::Build, Some(&field.window))
        .expect("开始构建");
    set_after_mirror_hook_for_test(Some(Box::new(|| {
        panic!("injected crash after first mirror rename");
    })));
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        store.save_build(run_id, &[], &field, &meta, RunCounts::default())
    }));
    assert!(crashed.is_err(), "必须注入镜像后的崩溃");
    drop(store);
    let mirror = mirror_path(&dir, &field);
    assert!(mirror.exists(), "故障点必须已经创建新镜像");

    let recovered = Store::open(&db).expect("重开时必须恢复");
    assert!(!mirror.exists(), "数据库没有快照时不得保留孤儿镜像");
    assert!(matches!(
        recovered.snapshot(&field.window),
        Err(StoreError::SnapshotMissing(_))
    ));
    let run = recovered
        .run(run_id)
        .expect("读取运行")
        .expect("运行必须存在");
    assert_eq!(run.status, RunStatus::Failed);
    drop(recovered);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[cfg(debug_assertions)]
fn failed_next_commit_cannot_roll_back_an_earlier_crash_recovery() {
    let dir = temp_dir("recovery-then-failure");
    let db = dir.join("pinfall.sqlite");
    let store_a = Store::open(&db).expect("打开存储 A");
    let store_b = Store::open(&db).expect("打开存储 B");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    let run_a = store_a
        .start_run(RunKind::Build, Some(&field.window))
        .expect("开始构建 A");
    set_after_mirror_hook_for_test(Some(Box::new(|| {
        panic!("injected crash in store A");
    })));
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        store_a.save_build(run_a, &[], &field, &meta, RunCounts::default())
    }));
    assert!(crashed.is_err());
    drop(store_a);
    rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .execute_batch(
            "CREATE TRIGGER fail_snapshot_insert BEFORE INSERT ON snapshots\n\
             BEGIN SELECT RAISE(ABORT, 'injected next commit failure'); END;",
        )
        .expect("安装后续提交故障");
    let next_error = store_b
        .save_snapshot(&field, &meta)
        .expect_err("后续提交必须失败");
    assert!(
        next_error
            .to_string()
            .contains("injected next commit failure")
    );
    let before_reopen = store_b
        .run(run_a)
        .expect("回滚后读取运行 A")
        .expect("运行 A 必须存在");
    assert_eq!(
        before_reopen.status,
        RunStatus::Running,
        "旧恢复必须随新事务回滚，再由继承的持久意图完成"
    );
    drop(store_b);

    let recovered = Store::open(&db).expect("重开存储");
    let run = recovered
        .run(run_a)
        .expect("读取运行 A")
        .expect("运行 A 必须存在");
    assert_eq!(
        run.status,
        RunStatus::Failed,
        "继承的持久意图必须在新构建回滚后完成旧运行恢复"
    );
    drop(recovered);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn fail_run_does_not_overwrite_a_terminal_success() {
    let dir = temp_dir("terminal-run");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let run_id = store.start_run(RunKind::Build, None).expect("开始运行");
    store
        .finish_run(run_id, RunCounts::default())
        .expect("成功结束");
    let succeeded = store
        .run(run_id)
        .expect("读取成功运行")
        .expect("运行必须存在");
    store
        .fail_run(run_id, "late failure must not overwrite success")
        .expect("重复终止必须是幂等操作");
    let after = store
        .run(run_id)
        .expect("再次读取运行")
        .expect("运行必须存在");
    assert_eq!(after.status, RunStatus::Succeeded);
    assert_eq!(after.finished_at, succeeded.finished_at);
    assert_eq!(after.error, succeeded.error);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[cfg(debug_assertions)]
fn concurrent_stores_cannot_leave_mirror_from_a_different_commit() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = temp_dir("concurrent");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    let mut first = field.clone();
    first.generated_at += chrono::Duration::hours(1);
    let mut second = field.clone();
    second.generated_at += chrono::Duration::hours(2);
    let store_a = Store::open(&db).expect("打开存储 A");
    let store_b = Store::open(&db).expect("打开存储 B");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (second_done_tx, second_done_rx) = mpsc::channel();
    let mirror = mirror_path(&dir, &field);
    let first_for_thread = first.clone();
    let meta_a = SnapshotMeta::new(config_hash(), Vec::new());
    let meta_b = SnapshotMeta::new(config_hash(), Vec::new());
    let handle_a = std::thread::spawn(move || {
        set_after_mirror_hook_for_test(Some(Box::new(move || {
            entered_tx.send(()).expect("通知镜像已替换");
            let _ = second_done_rx.recv_timeout(Duration::from_secs(1));
        })));
        store_a.save_snapshot(&first_for_thread, &meta_a)
    });
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("存储 A 必须到达镜像故障点");
    let handle_b = std::thread::spawn(move || {
        let result = store_b.save_snapshot(&second, &meta_b);
        let _ = second_done_tx.send(());
        result
    });
    handle_a.join().expect("存储 A 线程").expect("存储 A 保存");
    handle_b.join().expect("存储 B 线程").expect("存储 B 保存");

    let canonical = rusqlite::Connection::open(&db)
        .expect("读取最终数据库")
        .query_row("SELECT canonical_json FROM snapshots", [], |row| {
            row.get::<_, String>(0)
        })
        .expect("最终快照必须存在");
    assert_eq!(
        std::fs::read(&mirror).expect("最终镜像"),
        format!("{canonical}\n").as_bytes(),
        "镜像必须来自最终 SQLite 提交，不能来自另一个交错构建"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[cfg(debug_assertions)]
fn failed_mirror_compensation_is_recovered_from_persistent_intent() {
    let dir = temp_dir("compensation");
    let db = dir.join("pinfall.sqlite");
    let store = Store::open(&db).expect("打开存储");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    store.save_snapshot(&field, &meta).expect("写入旧提交");
    let mirror = mirror_path(&dir, &field);
    let previous = std::fs::read(&mirror).expect("旧镜像");
    let mut replacement = field.clone();
    replacement.generated_at += chrono::Duration::hours(1);
    rusqlite::Connection::open(&db)
        .expect("连接测试库")
        .execute_batch(
            "CREATE TRIGGER fail_snapshot_update BEFORE UPDATE ON snapshots\n\
             BEGIN SELECT RAISE(ABORT, 'injected snapshot failure'); END;",
        )
        .expect("安装提交故障");
    let blocked_mirror = mirror.clone();
    set_after_mirror_hook_for_test(Some(Box::new(move || {
        std::fs::remove_file(&blocked_mirror).expect("移除新镜像");
        std::fs::create_dir(&blocked_mirror).expect("用目录阻止补偿 rename");
    })));
    let error = store
        .save_snapshot(&replacement, &meta)
        .expect_err("数据库故障必须上报");
    assert!(
        error.to_string().contains("injected snapshot failure"),
        "必须保留原始提交错误：{error}"
    );
    assert!(
        error.to_string().contains("恢复"),
        "必须报告补偿失败：{error}"
    );
    std::fs::remove_dir(&mirror).expect("解除补偿阻塞");
    drop(store);

    let recovered = Store::open(&db).expect("重开时按持久意图恢复");
    assert_eq!(std::fs::read(&mirror).expect("恢复镜像"), previous);
    drop(recovered);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn reopen_reconciles_persistent_intent_with_committed_database() {
    let dir = temp_dir("committed-recovery");
    let db = dir.join("pinfall.sqlite");
    let field = fixture_field();
    let meta = SnapshotMeta::new(config_hash(), Vec::new());
    {
        let store = Store::open(&db).expect("打开存储");
        store.save_snapshot(&field, &meta).expect("提交快照");
    }
    let mirror = mirror_path(&dir, &field);
    std::fs::write(&mirror, b"corrupt mirror").expect("破坏提交后的镜像");

    let recovered = Store::open(&db).expect("重开恢复已提交镜像");
    assert_eq!(
        std::fs::read(&mirror).expect("读取恢复镜像"),
        format!("{}\n", to_canonical_json(&field).expect("canonical JSON")).as_bytes()
    );
    drop(recovered);
    let _ = std::fs::remove_dir_all(dir);
}
