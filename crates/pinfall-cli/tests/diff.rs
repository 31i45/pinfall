//! `pinfall diff` 的 CLI 级集成测试：用真实子进程驱动二进制，断言表格/JSON 输出、
//! top 截断、缺失快照的退出码。
//!
//! 与 store 层测试的区别：这里覆盖「参数解析 → 窗口表达式 → 存储查询 → 输出渲染 →
//! 退出码」整条链路，而非直接调用 typed 查询接口。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::{TimeZone, Utc};
use pinfall_pipeline::Cassette;
use pinfall_store::{SnapshotMeta, SourceCount, Store};
use pinfall_types::{
    CountryCode, HeatConfig, HeatField, PlaceId, SourceId, Window, canonical_digest,
};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于纪元")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pinfall-cli-diff-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

/// 通过真实子进程运行 CLI，捕获 stdout/stderr/退出码。
fn run_cli(db: &Path, logs: &Path, extra: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pinfall-cli"));
    cmd.arg("--db").arg(db).arg("--log-dir").arg(logs);
    cmd.args(extra);
    cmd.output().expect("启动 pinfall-cli 子进程")
}

/// 造出两个相邻日窗口快照：
/// - w1 用内嵌夹具（所有地点无基线，z = 0）；
/// - w2 删 London（消失）、Ukraine z 0→3.83（升温）、Tokyo z 0→-1.0（降温），
///   并新增 France(0.2)、Germany(0.1) 两个地点用于验证 top 截断。
fn seed_two_windows(db: &Path) {
    let store = Store::open(db).expect("打开存储");
    let before: HeatField = Cassette::embedded().expect("夹具合法").heatfield;
    let meta = SnapshotMeta::new(
        canonical_digest(&HeatConfig::load_embedded().expect("配置合法")).expect("摘要"),
        vec![SourceCount {
            source: SourceId::new("offline").expect("合法来源"),
            doc_count: 6,
        }],
    );
    store.save_snapshot(&before, &meta).expect("保存前窗口");

    let after_window = Window::ending_at(
        Utc.with_ymd_and_hms(2026, 12, 12, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        before.window.granularity,
    )
    .expect("合法窗口");
    let mut after = before.clone();
    after.window = after_window;

    let london = PlaceId::City(pinfall_types::CityId::new(2643743).expect("合法城市"));
    let tokyo = PlaceId::City(pinfall_types::CityId::new(1850147).expect("合法城市"));
    let ukraine = PlaceId::Country(CountryCode::new("UA").expect("合法国家"));
    after.cells.retain(|cell| cell.place != london);
    // 合成快照没有历史：手动给出「有统计证据」的基线，z 才能合法离开 0。
    let statistical = pinfall_types::CellBaseline {
        windows: 28,
        zero_windows: 0,
        mean_coverage: 5.0,
        std_coverage: 2.0,
        state_basis: pinfall_types::StateBasis::Statistical,
        z_saturated: false,
    };
    let ukraine_cell = after
        .cells
        .iter_mut()
        .find(|cell| cell.place == ukraine)
        .expect("乌克兰");
    ukraine_cell.breakdown.velocity_z = 3.83;
    ukraine_cell.baseline = statistical;
    let tokyo_cell = after
        .cells
        .iter_mut()
        .find(|cell| cell.place == tokyo)
        .expect("东京");
    tokyo_cell.breakdown.velocity_z = -1.0;
    tokyo_cell.baseline = statistical;

    // 用乌克兰单元作模板克隆，保证分项与量化合法，再覆盖地点身份与热度。
    let template = after
        .cells
        .iter()
        .find(|cell| cell.place == ukraine)
        .expect("乌克兰")
        .clone();
    let new_cell = |code: &str, en: &str, zh: &str, lat: f32, lon: f32, heat: f32| {
        let mut cell = template.clone();
        cell.place = PlaceId::Country(CountryCode::new(code).expect("合法国家"));
        cell.name_en = en.to_owned();
        cell.name_zh = zh.to_owned();
        cell.lat = lat;
        cell.lon = lon;
        cell.heat = heat;
        cell.top_keywords = Vec::new();
        cell
    };
    after
        .cells
        .push(new_cell("FR", "France", "法国", 46.0, 2.0, 0.2));
    after
        .cells
        .push(new_cell("DE", "Germany", "德国", 51.0, 10.0, 0.1));
    // Tokyo 1.0 / Ukraine 0.3925 / France 0.2 / Germany 0.1，仍按热度降序。
    after.validate().expect("后窗口必须合法");
    store.save_snapshot(&after, &meta).expect("保存后窗口");
}

#[test]
fn diff_table_output_lists_all_sections() {
    let dir = temp_dir("table");
    let db = dir.join("pinfall.sqlite");
    let logs = dir.join("logs");
    seed_two_windows(&db);

    let out = run_cli(&db, &logs, &["diff", "day:2026-12-11", "day:2026-12-12"]);
    assert!(out.status.success(), "diff 应成功：{:?}", out.status);
    let stdout = String::from_utf8(out.stdout).expect("stdout 为 UTF-8");
    for section in ["新增：", "消失：", "升温：", "降温："] {
        assert!(stdout.contains(section), "缺少分区 {section}：\n{stdout}");
    }
    assert!(stdout.contains("city:2643743"), "消失应含伦敦：\n{stdout}");
    assert!(stdout.contains("country:UA"), "升温应含乌克兰：\n{stdout}");
    assert!(stdout.contains("city:1850147"), "降温应含东京：\n{stdout}");
    assert!(stdout.contains("France"), "新增应含法国：\n{stdout}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diff_json_output_is_typed_and_complete() {
    let dir = temp_dir("json");
    let db = dir.join("pinfall.sqlite");
    let logs = dir.join("logs");
    seed_two_windows(&db);

    let out = run_cli(
        &db,
        &logs,
        &["diff", "day:2026-12-11", "day:2026-12-12", "--json"],
    );
    assert!(out.status.success(), "diff --json 应成功");
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("JSON 输出必须可解析");

    assert_eq!(value["removed"].as_array().expect("removed").len(), 1);
    assert_eq!(value["removed"][0]["place"]["id"], 2643743);
    assert_eq!(value["heated"].as_array().expect("heated").len(), 1);
    assert_eq!(value["heated"][0]["place"]["id"], "UA");
    let delta = value["heated"][0]["velocity_z_delta"]
        .as_f64()
        .expect("velocity_z_delta");
    assert!((delta - 3.83).abs() < 1e-4);
    assert_eq!(value["cooled"].as_array().expect("cooled").len(), 1);
    assert_eq!(value["cooled"][0]["place"]["id"], 1850147);
    assert_eq!(value["added"].as_array().expect("added").len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diff_top_limits_each_section() {
    let dir = temp_dir("top");
    let db = dir.join("pinfall.sqlite");
    let logs = dir.join("logs");
    seed_two_windows(&db);

    let out = run_cli(
        &db,
        &logs,
        &[
            "diff",
            "day:2026-12-11",
            "day:2026-12-12",
            "--json",
            "--top",
            "1",
        ],
    );
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON 可解析");
    assert_eq!(value["top_k"], 1);
    let added = value["added"].as_array().expect("added");
    assert_eq!(added.len(), 1, "--top 1 应截断新增列表");
    // 新增按热度降序，法国 0.2 > 德国 0.1。
    assert_eq!(added[0]["place"]["id"], "FR");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diff_missing_snapshot_fails_with_nonzero_exit() {
    let dir = temp_dir("missing");
    let db = dir.join("pinfall.sqlite");
    let logs = dir.join("logs");
    seed_two_windows(&db);

    let out = run_cli(&db, &logs, &["diff", "day:2026-12-13", "day:2026-12-14"]);
    assert_eq!(out.status.code(), Some(1), "缺失快照应返回退出码 1");
    let stderr = String::from_utf8(out.stderr).expect("stderr 为 UTF-8");
    assert!(
        stderr.contains("快照不存在"),
        "stderr 应明确指出快照不存在：\n{stderr}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
