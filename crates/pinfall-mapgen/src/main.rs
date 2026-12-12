//! `pinfall-mapgen` 命令行：构建、校验、预览 PFGRID v1 资产。

use std::path::PathBuf;
use std::process::ExitCode;

use pinfall_mapgen::{
    CITIES, Error, LEVEL_CELL_DEG_MILLI, Result, VerifyReport, build_assets, load_dataset,
    load_dataset_from, load_lakes, read_assets, render_preview, verify_assets, write_assets,
};
use pinfall_types::grid::SEA;

const USAGE: &str = "\
pinfall-mapgen — Natural Earth → PFGRID v1 点阵资产

用法：
  pinfall-mapgen [--build] [--verify] [--preview <png>] [--cell <1|0.5>]

选项：
  --build            从 data/cache 的 Natural Earth GeoJSON（国家 + 湖泊）重建资产；
                     缺任一数据文件都会报错退出
  --verify           校验 assets/world.grid.v1.bin 与 meta.json（默认动作）
  --preview <png>    把指定档位渲染为 PNG 预览
  --cell <deg>       预览/汇报使用的档位，1（默认）或 0.5；产物始终包含两档
  --px <n>           预览每格像素数，默认 4
  --data <path>      覆盖数据缓存路径
  --root <dir>       工作区根目录，默认当前目录
  -h, --help         显示本帮助
";

#[derive(Debug)]
struct Options {
    build: bool,
    verify: bool,
    preview: Option<PathBuf>,
    cell_deg_milli: u16,
    px_per_cell: u32,
    data: Option<PathBuf>,
    root: PathBuf,
    help: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            build: false,
            verify: false,
            preview: None,
            cell_deg_milli: LEVEL_CELL_DEG_MILLI[0],
            px_per_cell: 4,
            data: None,
            root: PathBuf::from("."),
            help: false,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("错误：{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let options = Options::parse(std::env::args().skip(1))?;
    if options.help {
        print!("{USAGE}");
        return Ok(());
    }
    let mut options = options;
    if !options.build && !options.verify && options.preview.is_none() {
        options.verify = true;
    }

    if options.build {
        let dataset = match &options.data {
            Some(path) => load_dataset_from(path)?,
            None => load_dataset(&options.root)?,
        };
        // 湖泊是必需输入：缺失或摘要漂移都会在这里显式失败，不会产出「没扣湖」的资产。
        let lakes = load_lakes(&options.root)?;
        let (asset, meta) = build_assets(&dataset, &lakes)?;
        let (asset_len, meta_len) = write_assets(&options.root, &asset, &meta)?;
        println!("构建完成");
        println!(
            "  数据源 {} · {} 国 · 顶点 {} 个 · sha256 {}",
            pinfall_mapgen::SOURCE_NAME,
            meta.countries.len(),
            dataset.vertex_count(),
            pinfall_mapgen::SOURCE_SHA256
        );
        println!(
            "  湖泊 {} · {} 个多边形 · sha256 {}",
            pinfall_mapgen::LAKES_NAME,
            lakes.len(),
            pinfall_mapgen::LAKES_SHA256
        );
        for (level, meta_level) in asset.levels.iter().zip(&meta.levels) {
            let land = level
                .country_idx
                .iter()
                .filter(|value| **value != SEA)
                .count();
            println!(
                "  {}‰ 档 {}×{} · 陆地 {} 格（{:.1}%）",
                meta_level.cell_deg_milli,
                meta_level.width,
                meta_level.height,
                land,
                100.0 * land as f64 / level.country_idx.len() as f64
            );
        }
        let (asset_path, meta_path) = pinfall_mapgen::assets_paths(&options.root);
        println!("  写入 {}（{} B）", asset_path.display(), asset_len);
        println!("  写入 {}（{} B）", meta_path.display(), meta_len);
    }

    if options.verify {
        let (asset, meta) = read_assets(&options.root)?;
        let report = verify_assets(&asset, &meta)?;
        print_report(&report, options.cell_deg_milli);
    }

    if let Some(path) = &options.preview {
        let (asset, meta) = read_assets(&options.root)?;
        let level = asset
            .level_with_cell_deg(options.cell_deg_milli)
            .ok_or_else(|| {
                Error::InvalidArgument(format!("资产中没有 {}‰ 档", options.cell_deg_milli))
            })?;
        render_preview(level, &meta.countries, path, options.px_per_cell)?;
        println!(
            "预览已写入 {}（{}×{} px，每格 {} px）",
            path.display(),
            u32::from(level.width) * options.px_per_cell,
            u32::from(level.height) * options.px_per_cell,
            options.px_per_cell
        );
    }
    Ok(())
}

fn print_report(report: &VerifyReport, focus_cell_deg_milli: u16) {
    println!("PFGRID v1 资产校验");
    println!(
        "  国家表 {} 项 · 资产 {} B（门禁 {} B）· {}",
        report.country_count,
        report.asset_bytes,
        pinfall_mapgen::MAX_ASSET_BYTES,
        pinfall_mapgen::ASSET_FILE
    );
    for level in &report.levels {
        let marker = if level.cell_deg_milli == focus_cell_deg_milli {
            " ←"
        } else {
            ""
        };
        println!(
            "  {}‰ 档 {}×{} · 陆地 {} 格（{:.2}% 格数 / {:.2}% 面积加权）{}",
            level.cell_deg_milli,
            level.width,
            level.height,
            level.land_cells,
            100.0 * level.cell_fraction,
            100.0 * level.area_fraction,
            marker
        );
        let cities: Vec<String> = level
            .cities
            .iter()
            .map(|city| {
                let found = city.found.as_deref().unwrap_or("海");
                format!("{}={}{}", city.name, found, if city.ok { "✓" } else { "✗" })
            })
            .collect();
        println!("     城市 {}", cities.join(" · "));
        let islands: Vec<String> = level
            .islands
            .iter()
            .map(|(code, name, count)| format!("{name}({code}) {count} 格"))
            .collect();
        println!("     岛屿 {}", islands.join(" · "));
        println!(
            "     孤点 陆地 {} · 海洋 {} · 单格国家 {} · 检查项 {} 城 + {} 岛",
            level.isolated_land,
            level.isolated_sea,
            level.single_cell_countries,
            CITIES.len(),
            level.islands.len()
        );
    }
    println!("VERIFY OK");
}

impl Options {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self> {
        let args: Vec<String> = args.collect();
        let mut options = Self::default();
        let mut index = 0;
        while index < args.len() {
            let flag = args[index].as_str();
            match flag {
                "--build" => options.build = true,
                "--verify" => options.verify = true,
                "--preview" => {
                    options.preview = Some(PathBuf::from(take_value(&args, &mut index, flag)?));
                }
                "--cell" => {
                    options.cell_deg_milli = parse_cell(&take_value(&args, &mut index, flag)?)?;
                }
                "--px" => {
                    let raw = take_value(&args, &mut index, flag)?;
                    options.px_per_cell = raw.parse().map_err(|_| {
                        Error::InvalidArgument(format!("--px 需要正整数，收到 {raw:?}"))
                    })?;
                    if options.px_per_cell == 0 {
                        return Err(Error::InvalidArgument("--px 不能为 0".to_owned()));
                    }
                }
                "--data" => {
                    options.data = Some(PathBuf::from(take_value(&args, &mut index, flag)?))
                }
                "--root" => options.root = PathBuf::from(take_value(&args, &mut index, flag)?),
                "-h" | "--help" => options.help = true,
                other => {
                    return Err(Error::InvalidArgument(format!(
                        "未知参数 {other:?}；使用 --help 查看用法"
                    )));
                }
            }
            index += 1;
        }
        Ok(options)
    }
}

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| Error::InvalidArgument(format!("{flag} 缺少参数值")))
}

fn parse_cell(value: &str) -> Result<u16> {
    let degrees: f64 = value
        .parse()
        .map_err(|_| Error::InvalidArgument(format!("--cell 需要数字，收到 {value:?}")))?;
    let milli = (degrees * 1000.0).round();
    let milli = u16::try_from(milli as i64)
        .map_err(|_| Error::InvalidArgument(format!("--cell {value} 超出范围")))?;
    if !LEVEL_CELL_DEG_MILLI.contains(&milli) {
        return Err(Error::InvalidArgument(format!(
            "--cell 只支持 {LEVEL_CELL_DEG_MILLI:?}（千分之一度），收到 {value:?}"
        )));
    }
    Ok(milli)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options> {
        Options::parse(args.iter().map(|argument| (*argument).to_owned()))
    }

    #[test]
    fn defaults_focus_on_one_degree() {
        let options = parse(&[]).expect("空参数合法");
        assert!(!options.build && !options.verify && options.preview.is_none());
        assert_eq!(options.cell_deg_milli, 1_000);
        assert_eq!(options.px_per_cell, 4);
        assert!(!options.help);
    }

    #[test]
    fn accepts_half_degree_and_pixel_scale() {
        let options = parse(&["--build", "--cell", "0.5", "--px", "3"]).expect("合法参数");
        assert!(options.build);
        assert_eq!(options.cell_deg_milli, 500);
        assert_eq!(options.px_per_cell, 3);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--cell", "2"]).is_err(), "只支持契约两档");
        assert!(parse(&["--cell", "abc"]).is_err());
        assert!(parse(&["--px", "0"]).is_err());
        assert!(parse(&["--preview"]).is_err(), "缺少参数值");
        assert!(parse(&["--unknown"]).is_err());
    }
}
