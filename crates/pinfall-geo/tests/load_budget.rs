//! 资产体积与加载时间预算。
//!
//! 单独成一个测试二进制，避免与其他金样测试并行加载同一份 3.9 MB 资产造成
//! 内存带宽竞争，从而使时间断言失真。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use pinfall_geo::GazetteerAnchorer;

fn asset_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/gazetteer.v1.bin")
}

#[test]
fn asset_size_and_load_time_are_within_budget() {
    let path = asset_path();
    let size = std::fs::metadata(&path).expect("资产文件存在").len();
    assert!(size < 12 * 1024 * 1024, "资产 {size} 字节超过 12 MiB");

    // 共享 CI 上可能有其他任务并行占用 CPU，单次测量会被调度抖动放大。
    // 取 5 次加载的最小值作为预算判据（每次都是完整解码 + 校验 + 建索引）。
    let mut best = Duration::MAX;
    let mut last = None;
    for attempt in 1..=5 {
        let start = Instant::now();
        let anchorer = GazetteerAnchorer::load_embedded().expect("地名库资产必须已生成且合法");
        let elapsed = start.elapsed();
        println!("第 {attempt} 次资产加载耗时 {elapsed:?}");
        assert!(anchorer.gazetteer().cities.len() > 20_000);
        assert!(anchorer.gazetteer().countries.len() > 200);
        best = best.min(elapsed);
        last = Some(elapsed);
    }
    println!("最快加载耗时 {best:?}（最后一次 {last:?}）");
    assert!(
        best < Duration::from_millis(150),
        "最快加载耗时 {best:?} 超过 150ms"
    );
}
