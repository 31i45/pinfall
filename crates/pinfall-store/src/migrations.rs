//! 显式 schema 迁移：版本号只来自 `schema_migrations` 表，禁止隐式 ALTER。
//!
//! 新增结构必须追加一条新迁移；已发布的迁移 SQL 不允许改写，否则旧库无法复现。

use chrono::Utc;
use rusqlite::{Connection, params};

use crate::error::{StoreError, StoreResult};

/// 本实现支持的最高 schema 版本。
pub const LATEST_SCHEMA_VERSION: u32 = 2;

const MIGRATION_1: &str = r#"
CREATE TABLE documents (
    doc_id          TEXT PRIMARY KEY NOT NULL,
    source_id       TEXT NOT NULL,
    canonical_url   TEXT NOT NULL UNIQUE,
    title           TEXT NOT NULL,
    summary         TEXT,
    published_at    TEXT,
    fetched_at      TEXT NOT NULL,
    lang            TEXT NOT NULL,
    geo_hints_json  TEXT NOT NULL,
    raw_json        TEXT NOT NULL,
    normalized_json TEXT NOT NULL,
    anchored_json   TEXT NOT NULL
);

CREATE INDEX documents_by_published ON documents(published_at);
CREATE INDEX documents_by_source ON documents(source_id);

CREATE TABLE places (
    place_token TEXT PRIMARY KEY NOT NULL,
    kind        TEXT NOT NULL,
    country     TEXT,
    city_id     INTEGER,
    name_en     TEXT NOT NULL,
    name_zh     TEXT NOT NULL,
    lat         REAL NOT NULL,
    lon         REAL NOT NULL
);

CREATE TABLE keywords (
    window_start  TEXT NOT NULL,
    window_end    TEXT NOT NULL,
    granularity   TEXT NOT NULL,
    term          TEXT NOT NULL,
    lang          TEXT NOT NULL,
    tf            INTEGER NOT NULL,
    df            INTEGER NOT NULL,
    tf_idf        REAL NOT NULL,
    burst         REAL NOT NULL,
    places_json   TEXT NOT NULL,
    PRIMARY KEY (window_start, window_end, granularity, term)
);

CREATE TABLE snapshots (
    snapshot_id     INTEGER PRIMARY KEY AUTOINCREMENT,
    window_start    TEXT NOT NULL,
    window_end      TEXT NOT NULL,
    granularity     TEXT NOT NULL,
    algo_version    TEXT NOT NULL,
    config_hash     TEXT NOT NULL,
    heatfield_schema INTEGER NOT NULL,
    generated_at    TEXT NOT NULL,
    digest          TEXT NOT NULL,
    canonical_json  TEXT NOT NULL,
    stored_at       TEXT NOT NULL,
    UNIQUE (window_start, window_end, granularity)
);

CREATE TABLE snapshot_sources (
    window_start TEXT NOT NULL,
    window_end   TEXT NOT NULL,
    granularity  TEXT NOT NULL,
    source_id    TEXT NOT NULL,
    doc_count    INTEGER NOT NULL,
    PRIMARY KEY (window_start, window_end, granularity, source_id)
);

CREATE TABLE runs (
    run_id       INTEGER PRIMARY KEY AUTOINCREMENT,
    kind         TEXT NOT NULL,
    status       TEXT NOT NULL,
    window_start TEXT,
    window_end   TEXT,
    granularity  TEXT,
    algo_version TEXT,
    config_hash  TEXT,
    started_at   TEXT NOT NULL,
    finished_at  TEXT,
    documents    INTEGER NOT NULL DEFAULT 0,
    places       INTEGER NOT NULL DEFAULT 0,
    keywords     INTEGER NOT NULL DEFAULT 0,
    error        TEXT
);
"#;

const MIGRATION_2: &str = r#"
ALTER TABLE documents ADD COLUMN publisher_id TEXT;
ALTER TABLE documents ADD COLUMN time_quality TEXT;
CREATE INDEX documents_by_publisher ON documents(publisher_id);
"#;

const MIGRATIONS: &[(u32, &str)] = &[(1, MIGRATION_1), (2, MIGRATION_2)];

/// 只读打开时校验 schema，不创建版本表、不执行迁移。
pub fn check_current(conn: &Connection) -> StoreResult<()> {
    let current: u32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(|err| StoreError::Migration(format!("只读校验迁移版本失败：{err}")))?;
    if current != LATEST_SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema {
            found: current,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    Ok(())
}

/// 执行全部缺失迁移；每一步都在独立事务中完成并写入版本行。
pub fn migrate(conn: &mut Connection) -> StoreResult<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;\n\
         PRAGMA journal_mode = WAL;\n\
         PRAGMA synchronous = NORMAL;\n\
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(|err| StoreError::Migration(format!("设置连接参数失败：{err}")))?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (\n\
             version    INTEGER PRIMARY KEY NOT NULL,\n\
             applied_at TEXT NOT NULL\n\
         );",
    )
    .map_err(|err| StoreError::Migration(format!("创建迁移版本表失败：{err}")))?;

    let current: u32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(|err| StoreError::Migration(format!("读取迁移版本失败：{err}")))?;

    if current > LATEST_SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema {
            found: current,
            supported: LATEST_SCHEMA_VERSION,
        });
    }

    for (version, sql) in MIGRATIONS {
        if *version <= current {
            continue;
        }
        let tx = conn
            .transaction()
            .map_err(|err| StoreError::Migration(format!("开启迁移事务失败：{err}")))?;
        tx.execute_batch(sql)
            .map_err(|err| StoreError::Migration(format!("执行迁移 v{version} 失败：{err}")))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![version, Utc::now().to_rfc3339()],
        )
        .map_err(|err| StoreError::Migration(format!("记录迁移版本 v{version} 失败：{err}")))?;
        tx.commit()
            .map_err(|err| StoreError::Migration(format!("提交迁移 v{version} 失败：{err}")))?;
    }

    Ok(())
}
