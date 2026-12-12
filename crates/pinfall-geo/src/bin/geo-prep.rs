//! 地名库预处理入口。
//!
//! 示例：
//! `cargo run -p pinfall-geo --bin geo-prep -- --input data/cache --out assets/gazetteer.v1.bin`

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "geo-prep",
    about = "从 GeoNames + Natural Earth 生成 pinfall 地名库资产"
)]
struct Args {
    /// 原始数据目录（cities15000.zip、countryInfo.txt、alternateNamesV2.zip 等）。
    #[arg(long, default_value = "data/cache")]
    input: PathBuf,

    /// 输出资产路径。
    #[arg(long, default_value = "assets/gazetteer.v1.bin")]
    out: PathBuf,

    /// 忽略别名过滤缓存，重新流式扫描 alternateNames。
    #[arg(long)]
    refresh: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match pinfall_geo::prep::run(&args.input, &args.out, args.refresh) {
        Ok(stats) => {
            println!(
                "gazetteer: {} 国家 / {} 行政区 / {} 城市 / {} 别名文本 / {} 条目 / {:.2} MiB → {}",
                stats.countries,
                stats.admin1,
                stats.cities,
                stats.alias_texts,
                stats.alias_entries,
                stats.bytes as f64 / (1024.0 * 1024.0),
                args.out.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("geo-prep 失败：{error}");
            ExitCode::FAILURE
        }
    }
}
