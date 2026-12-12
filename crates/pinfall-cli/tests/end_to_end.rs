//! CLI 端到端：离线 build → 快照 → 读回 → 四种导出 → 回放/采集。

use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use pinfall_cli::{CliError, run_args};
use pinfall_store::Store;
use pinfall_types::HeatField;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-cli-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

fn args(db: &Path, rest: &[&str]) -> Vec<String> {
    let mut out = vec![
        "pinfall".to_owned(),
        "--db".to_owned(),
        db.display().to_string(),
    ];
    out.extend(rest.iter().map(|item| (*item).to_owned()));
    out
}

#[test]
fn offline_build_is_reproducible_and_readable() {
    let dir = temp_dir("build");
    let db = dir.join("pinfall.sqlite");
    run_args(args(&db, &["build", "--window", "day"])).expect("首次构建");

    let snapshot = dir
        .join("snapshots")
        .join("pinfall.sqlite")
        .join("snapshot-day-20261210T000000Z-20261211T000000Z.json");
    let first = std::fs::read(&snapshot).expect("快照文件");
    let store = Store::open(&db).expect("打开存储");
    let loaded = store
        .snapshot(&store.windows().expect("窗口")[0])
        .expect("读取");
    assert_eq!(loaded.field.cells.len(), 3);
    assert_eq!(loaded.field.keywords.len(), 5);

    run_args(args(&db, &["build", "--window", "day"])).expect("二次构建");
    assert_eq!(std::fs::read(&snapshot).expect("二次快照"), first);

    run_args(args(
        &db,
        &[
            "replay",
            "--from",
            "day:2026-12-10",
            "--to",
            "day:2026-12-11",
        ],
    ))
    .expect("回放摘要必须一致");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn exports_are_valid_files() {
    let dir = temp_dir("export");
    let db = dir.join("pinfall.sqlite");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).expect("创建输出目录");
    run_args(args(&db, &["build", "--window", "day"])).expect("构建");

    run_args(args(
        &db,
        &[
            "export",
            "--format",
            "heatfield",
            "--out",
            out.to_str().unwrap(),
        ],
    ))
    .expect("导出 heatfield");
    let heatfield_path = out.join("pinfall-day-20261210-heatfield.json");
    let text = std::fs::read_to_string(&heatfield_path).expect("读取 heatfield");
    let field: HeatField = serde_json::from_str(&text).expect("解析 HeatField");
    field.validate().expect("导出结果必须通过契约校验");

    run_args(args(
        &db,
        &["export", "--format", "json", "--out", out.to_str().unwrap()],
    ))
    .expect("导出 json 包");
    let bundle: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out.join("pinfall-day-20261210-bundle.json")).expect("读取包"),
    )
    .expect("解析包");
    assert!(bundle.get("heatfield").is_some());
    assert!(bundle.get("sources").is_some());
    assert!(bundle.get("digest").is_some());

    run_args(args(
        &db,
        &["export", "--format", "csv", "--out", out.to_str().unwrap()],
    ))
    .expect("导出 CSV");
    let mut reader = csv::Reader::from_path(out.join("pinfall-day-20261210-places-keywords.csv"))
        .expect("打开 CSV");
    assert_eq!(reader.headers().expect("表头").len(), 21);
    assert!(reader.records().count() > 0);

    run_args(args(
        &db,
        &["export", "--format", "png", "--out", out.to_str().unwrap()],
    ))
    .expect("导出 PNG");
    let png_path = out.join("pinfall-day-20261210-map.png");
    let first_png = std::fs::read(&png_path).expect("读取 PNG");
    let second_png = out.join("map-again.png");
    run_args(args(
        &db,
        &[
            "export",
            "--format",
            "png",
            "--out",
            second_png.to_str().unwrap(),
        ],
    ))
    .expect("二次导出 PNG");
    assert_eq!(
        std::fs::read(&second_png).expect("二次 PNG"),
        first_png,
        "同一快照与主题令牌必须产出字节一致的 PNG"
    );
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&png_path).expect("打开 PNG"),
    ));
    let reader = decoder.read_info().expect("PNG 头");
    assert_eq!(reader.info().width, 720);
    assert_eq!(reader.info().height, 360);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn collect_offline_stores_documents() {
    let dir = temp_dir("collect");
    let db = dir.join("pinfall.sqlite");
    run_args(args(&db, &["collect", "--offline", "--limit", "3"])).expect("离线采集");
    let store = Store::open(&db).expect("打开存储");
    let window = pinfall_types::Window::ending_at(
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        pinfall_types::Granularity::Day,
    )
    .expect("合法窗口");
    let documents = store.documents_in_window(&window).expect("窗口文档");
    assert_eq!(documents.len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn live_mode_requires_sources_and_bench_is_deterministic() {
    let dir = temp_dir("live");
    let db = dir.join("pinfall.sqlite");
    let missing = dir.join("absent-sources.json");
    let missing = missing.display().to_string();
    let err = run_args(args(
        &db,
        &["build", "--window", "day", "--live", "--sources", &missing],
    ))
    .expect_err("缺少采集配置必须明确报错");
    assert!(
        matches!(err, CliError::Ingest(_) | CliError::Io(_)),
        "{err}"
    );
    let store = Store::open(&db).expect("打开存储");
    assert!(
        store.windows().expect("窗口列表").is_empty(),
        "失败时不得写入任何快照"
    );

    run_args(args(&db, &["bench", "--iterations", "2"])).expect("基准必须字节一致");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clear_requires_confirmation_and_preserves_unmanaged_files() {
    let dir = temp_dir("clear");
    let db = dir.join("pinfall.sqlite");
    let log_dir = dir.join("logs");
    let snapshots = dir.join("snapshots").join("pinfall.sqlite");
    let export = dir.join("out").join("heatfield.json");
    run_args(args(&db, &["build", "--window", "day"])).expect("构建待清除数据");
    run_args(args(
        &db,
        &[
            "export",
            "--format",
            "heatfield",
            "--out",
            export.to_str().expect("导出路径"),
        ],
    ))
    .expect("导出文件不应由 clear 管理");

    std::fs::create_dir_all(&log_dir).expect("日志目录");
    std::fs::write(log_dir.join("pinfall.log"), "current log").expect("当前日志");
    std::fs::write(log_dir.join("pinfall.log.1"), "previous log").expect("上一轮日志");
    std::fs::write(log_dir.join("other.log"), "keep").expect("无关日志");
    std::fs::write(snapshots.join("notes.txt"), "keep").expect("无关快照目录文件");
    let fractional_snapshot = snapshots
        .join("snapshot-custom-20261210T000000.100000000Z-20261210T000001.100000000Z.json");
    std::fs::write(&fractional_snapshot, "fractional snapshot").expect("小数秒快照镜像");
    std::fs::write(
        snapshots.join(".snapshot-day-20261210T000000Z-20261211T000000Z.json.123.4.tmp"),
        "orphan temporary bytes",
    )
    .expect("快照临时文件");
    std::fs::write(
        snapshots.join(".snapshot-day orphan.1.tmp"),
        "user-owned lookalike",
    )
    .expect("相似命名临时文件");
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = db.as_os_str().to_owned();
        sidecar.push(suffix);
        std::fs::write(sidecar, "sidecar").expect("SQLite sidecar");
    }
    let settings = dir.join("settings.json");
    std::fs::write(&settings, r#"{"language":"zh"}"#).expect("桌面设置");

    let error = run_args(args(&db, &["clear"])).expect_err("无 --yes 必须拒绝");
    assert!(matches!(error, CliError::Usage(_)), "{error}");
    assert!(db.exists(), "未确认时不得删除数据库");

    let binary = env!("CARGO_BIN_EXE_pinfall-cli");
    let output = std::process::Command::new(binary)
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["clear", "--yes"])
        .output()
        .expect("运行真实 CLI 清除命令");
    assert!(
        output.status.success(),
        "clear 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );

    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut path = db.as_os_str().to_owned();
        path.push(suffix);
        assert!(!PathBuf::from(path).exists(), "数据库及 sidecar 必须删除");
    }
    assert!(!log_dir.join("pinfall.log").exists());
    assert!(!log_dir.join("pinfall.log.1").exists());
    assert!(log_dir.join("other.log").exists());
    assert!(!snapshots.join(".mirror-intent").exists());
    assert!(
        !fractional_snapshot.exists(),
        "小数秒快照镜像也必须由 clear 管理"
    );
    assert!(
        !snapshots
            .join(".snapshot-day-20261210T000000Z-20261211T000000Z.json.123.4.tmp")
            .exists()
    );
    assert!(snapshots.join(".snapshot-day orphan.1.tmp").exists());
    assert_eq!(
        std::fs::read_dir(&snapshots)
            .expect("快照目录")
            .filter_map(Result::ok)
            .filter(|entry| { entry.file_name().to_string_lossy().starts_with("snapshot-") })
            .count(),
        0,
        "生成的快照镜像必须全部删除"
    );
    assert!(snapshots.join("notes.txt").exists());
    assert!(export.exists(), "导出文件必须保留");
    assert!(settings.exists(), "桌面设置必须保留");

    let second = std::process::Command::new(binary)
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["clear", "--yes"])
        .output()
        .expect("重复清除必须幂等");
    assert!(
        second.status.success(),
        "重复 clear 失败：{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        !log_dir.join("pinfall.log").exists(),
        "clear 自身不得重新创建日志"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn real_cli_rotates_logs_at_startup() {
    let dir = temp_dir("log-rotation");
    let db = dir.join("pinfall.sqlite");
    let log_dir = dir.join("logs");
    std::fs::create_dir_all(&log_dir).expect("日志目录");
    let current = log_dir.join("pinfall.log");
    let previous = log_dir.join("pinfall.log.1");
    std::fs::write(&current, vec![b'x'; 1024 * 1024]).expect("达到阈值的当前日志");
    std::fs::write(&previous, "old generation").expect("旧轮替日志");
    std::fs::write(log_dir.join("other.log"), "keep").expect("无关日志");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pinfall-cli"))
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["bench", "--iterations", "1"])
        .output()
        .expect("运行真实 CLI bench");
    assert!(
        output.status.success(),
        "bench 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::metadata(&previous).expect("轮替日志").len(),
        1024 * 1024
    );
    assert!(current.exists(), "bench 应创建新的当前日志");
    assert!(log_dir.join("other.log").exists());
    assert_eq!(
        std::fs::read_dir(&log_dir)
            .expect("日志目录")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("pinfall.log")
            })
            .count(),
        2,
        "Pinfall 日志最多保留当前和上一轮两份"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(target_os = "windows")]
#[test]
fn clear_stops_before_touching_anything_when_database_is_in_use() {
    let dir = temp_dir("clear-locked");
    let db = dir.join("pinfall.sqlite");
    let log_dir = dir.join("logs");
    run_args(args(&db, &["build", "--window", "day"])).expect("构建待清除数据");
    let log = log_dir.join("pinfall.log");
    std::fs::create_dir_all(&log_dir).expect("日志目录");
    std::fs::write(&log, "keep on failure").expect("日志");
    let open_store = Store::open(&db).expect("保持数据库句柄");

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pinfall-cli"))
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["clear", "--yes"])
        .output()
        .expect("运行占用中的 clear");
    assert!(!output.status.success(), "占用中的数据库不得报告清除成功");
    assert!(db.exists(), "主库删除失败时主库必须仍在");
    assert!(log.exists(), "主库删除失败时不得继续删除日志");
    assert!(
        dir.join("snapshots")
            .join("pinfall.sqlite")
            .join("snapshot-day-20261210T000000Z-20261211T000000Z.json")
            .exists(),
        "主库删除失败时不得继续删除镜像"
    );

    drop(open_store);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clear_preserves_other_database_mirrors_and_lookalike_files() {
    let dir = temp_dir("clear-isolation");
    let first_db = dir.join("first.sqlite");
    let second_db = dir.join("second.sqlite");
    run_args(args(&first_db, &["build", "--window", "day"])).expect("构建第一个数据库");
    run_args(args(&second_db, &["build", "--window", "day"])).expect("构建第二个数据库");
    let file_name = "snapshot-day-20261210T000000Z-20261211T000000Z.json";
    let first_mirror = dir.join("snapshots").join("first.sqlite").join(file_name);
    let second_mirror = dir.join("snapshots").join("second.sqlite").join(file_name);
    let lookalike = dir
        .join("snapshots")
        .join("first.sqlite")
        .join("snapshot-manual.json");
    let invalid_date = dir
        .join("snapshots")
        .join("first.sqlite")
        .join("snapshot-day-20261340T250000Z-20261401T000000Z.json");
    assert!(first_mirror.exists());
    assert!(second_mirror.exists());
    std::fs::write(&lookalike, "user-owned").expect("相似命名用户文件");
    std::fs::write(&invalid_date, "user-owned").expect("非法日期用户文件");

    run_args(args(&first_db, &["clear", "--yes"])).expect("清除第一个数据库");
    assert!(!first_db.exists(), "目标数据库应删除");
    assert!(!first_mirror.exists(), "目标数据库镜像应删除");
    assert!(second_db.exists(), "另一个数据库必须保留");
    assert!(second_mirror.exists(), "另一个数据库的镜像必须保留");
    assert!(lookalike.exists(), "相似命名用户文件必须保留");
    assert!(invalid_date.exists(), "非法日历日期文件必须保留");

    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(debug_assertions)]
#[test]
fn read_only_forced_exit_helper() {
    let Ok(db) = std::env::var("PINFALL_TEST_READ_ONLY_DB") else {
        return;
    };
    let record = std::env::var("PINFALL_TEST_READ_ONLY_RECORD").expect("副本路径记录文件");
    let store = Store::open_read_only(Path::new(&db)).expect("子进程打开只读副本");
    let copy_dir = store
        .read_only_copy_dir_for_test()
        .expect("子进程只读副本目录");
    std::fs::write(record, copy_dir.display().to_string()).expect("记录副本路径");
    // 与强制终止一样不运行任何析构；OS 关闭句柄后，父进程必须能清理遗留副本。
    std::process::exit(42);
}

#[cfg(debug_assertions)]
fn forced_exit_copy(db: &Path, record: &Path) -> PathBuf {
    let output = std::process::Command::new(std::env::current_exe().expect("当前测试二进制"))
        .args(["--exact", "read_only_forced_exit_helper"])
        .env("PINFALL_TEST_READ_ONLY_DB", db)
        .env("PINFALL_TEST_READ_ONLY_RECORD", record)
        .output()
        .expect("启动强制退出的只读子进程");
    assert_eq!(
        output.status.code(),
        Some(42),
        "子进程未按预期退出：stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let path = PathBuf::from(std::fs::read_to_string(record).expect("读取副本路径"));
    assert!(path.is_dir(), "强制退出必须遗留真实数据库副本");
    path
}

#[cfg(debug_assertions)]
#[test]
fn clear_selectively_removes_forced_exit_copies_and_retries_without_database() {
    let dir = temp_dir("clear-read-only-copies");
    let first_dir = dir.join("first");
    let second_dir = dir.join("second");
    std::fs::create_dir_all(&first_dir).expect("第一库目录");
    std::fs::create_dir_all(&second_dir).expect("第二库目录");
    // 相同 basename 证明归属来自规范完整路径，而不是文件名。
    let first_db = first_dir.join("pinfall.sqlite");
    let second_db = second_dir.join("pinfall.sqlite");
    run_args(args(&first_db, &["build", "--window", "day"])).expect("构建第一个数据库");
    run_args(args(&second_db, &["build", "--window", "day"])).expect("构建第二个数据库");
    let first_copy = forced_exit_copy(&first_db, &dir.join("first-copy.txt"));
    let second_copy = forced_exit_copy(&second_db, &dir.join("second-copy.txt"));

    let mut lookalike_name = first_copy.file_name().expect("副本目录名").to_os_string();
    lookalike_name.push("-user");
    let lookalike = first_copy.with_file_name(lookalike_name);
    std::fs::create_dir(&lookalike).expect("相同 owner 的相似命名目录");
    std::fs::write(lookalike.join("keep"), "user-owned").expect("相似目录内容");
    let legacy = std::env::temp_dir().join(format!(
        "pinfall-read-only-legacy-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    std::fs::create_dir(&legacy).expect("旧命名目录");
    std::fs::write(legacy.join("keep"), "user-owned").expect("旧命名目录内容");

    let error = run_args(args(&first_db, &["clear"])).expect_err("无 --yes 必须拒绝");
    assert!(matches!(error, CliError::Usage(_)), "{error}");
    assert!(first_copy.exists(), "未确认时不得删除只读副本");
    assert!(second_copy.exists(), "未确认时不得删除其他库副本");

    let binary = env!("CARGO_BIN_EXE_pinfall-cli");
    let output = std::process::Command::new(binary)
        .arg("--db")
        .arg(&first_db)
        .arg("--log-dir")
        .arg(dir.join("logs"))
        .args(["clear", "--yes"])
        .output()
        .expect("运行真实 CLI 清除副本");
    assert!(
        output.status.success(),
        "clear 失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!first_db.exists());
    assert!(!first_copy.exists(), "目标库强制退出副本必须删除");
    assert!(second_db.exists(), "另一个同 basename 数据库必须保留");
    assert!(second_copy.exists(), "另一个同 basename 数据库副本必须保留");
    assert!(lookalike.join("keep").exists(), "相似命名用户目录必须保留");
    assert!(
        legacy.join("keep").exists(),
        "旧命名目录不得按当前格式猜测删除"
    );

    // 主库已不存在时，clear 仍需通过规范父目录找到同一 owner 并清理重试遗留。
    run_args(args(&first_db, &["build", "--window", "day"])).expect("重建目标数据库");
    let retry_copy = forced_exit_copy(&first_db, &dir.join("retry-copy.txt"));
    std::fs::remove_file(&first_db).expect("模拟主库已被前一次操作删除");
    let retry = std::process::Command::new(binary)
        .arg("--db")
        .arg(&first_db)
        .arg("--log-dir")
        .arg(dir.join("logs"))
        .args(["clear", "--yes"])
        .output()
        .expect("主库缺失时重试 clear");
    assert!(
        retry.status.success(),
        "主库缺失时重试失败：{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert!(!retry_copy.exists(), "主库缺失时仍必须删除匹配的遗留副本");
    assert!(second_copy.exists(), "重试仍不得影响另一个数据库副本");
    assert!(lookalike.join("keep").exists());

    run_args(args(&second_db, &["clear", "--yes"])).expect("清理第二个数据库");
    assert!(!second_copy.exists());
    let _ = std::fs::remove_dir_all(lookalike);
    let _ = std::fs::remove_dir_all(legacy);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(all(debug_assertions, target_os = "windows"))]
#[test]
fn clear_reports_open_read_only_copy_and_retries_after_close() {
    let dir = temp_dir("clear-open-read-only-copy");
    let db = dir.join("pinfall.sqlite");
    let log_dir = dir.join("logs");
    std::fs::create_dir_all(&log_dir).expect("日志目录");
    let log = log_dir.join("pinfall.log");
    std::fs::write(&log, "keep on failure").expect("日志");
    run_args(args(&db, &["build", "--window", "day"])).expect("构建待清除数据");
    let mirror = dir
        .join("snapshots")
        .join("pinfall.sqlite")
        .join("snapshot-day-20261210T000000Z-20261211T000000Z.json");
    let viewer = Store::open_read_only(&db).expect("保持只读副本句柄");
    let copy_dir = viewer
        .read_only_copy_dir_for_test()
        .expect("只读副本目录")
        .to_path_buf();

    let binary = env!("CARGO_BIN_EXE_pinfall-cli");
    let output = std::process::Command::new(binary)
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["clear", "--yes"])
        .output()
        .expect("运行副本占用中的 clear");
    assert!(!output.status.success(), "副本占用时不得报告清除成功");
    assert!(db.exists(), "副本删除失败时不得继续删除主库");
    assert!(copy_dir.exists(), "占用中的副本目录应仍存在");
    assert!(log.exists(), "副本删除失败时不得继续删除日志");
    assert!(mirror.exists(), "副本删除失败时不得继续删除镜像");

    drop(viewer);
    let retry = std::process::Command::new(binary)
        .arg("--db")
        .arg(&db)
        .arg("--log-dir")
        .arg(&log_dir)
        .args(["clear", "--yes"])
        .output()
        .expect("关闭副本后重试 clear");
    assert!(
        retry.status.success(),
        "关闭后重试失败：{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert!(!db.exists());
    assert!(!copy_dir.exists());
    assert!(!log.exists());
    assert!(!mirror.exists());
    let _ = std::fs::remove_dir_all(dir);
}
