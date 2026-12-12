//! 地理覆盖硬断言（地图侧）：`meta.countries` 中每个 ISO2 在 0.5° 档至少有一个陆地格。
//!
//! 覆盖来自 Natural Earth 1:50m `admin_0_countries`，0.5° 档按「单格内陆地覆盖率 ≥ 25%」
//! 判定陆地，因此国土面积不足一格、或单格内陆地占比低于 25% 的微型国家/岛屿会被整格
//! 吞并（见 `docs/map-asset.md` §9）。这类国家只能进入本文件的显式例外清单，并且必须
//! 写明「为什么数据源本身没有」；不允许放宽阈值、按面积排外或模糊兜底。
//!
//! 例外清单的维护规则：条目只允许删除。任何一个例外国家若在资产里重新有了陆地格，
//! 测试会以「例外清单必须收窄」硬失败。

use std::collections::BTreeMap;
use std::path::PathBuf;

use pinfall_mapgen::read_assets;
use pinfall_types::grid::{COUNTRY_BASE, LAND_NO_COUNTRY};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 一组共享同一中文理由的国家；每个 ISO2 都显式写在 `codes` 里。
struct ExceptionGroup {
    /// 「数据源本身为什么没有这个国家的陆地格」。
    reason: &'static str,
    /// 适用该理由的 ISO2。
    codes: &'static [&'static str],
}

/// 0.5° 档的国家覆盖例外（当前为 0 项）。
///
/// 曾经有 60 项（微型国家/岛屿整国不足单格覆盖率），自从引入「最小可见性」补齐
/// （`pinfall_mapgen::ensure_minimum_visibility`）后全部收窄为 0：
/// 每个有 ISO2 的国家在两档都至少有一个属于本国的陆地格。
///
/// 保留这个清单（而不是删掉机制）是为了让未来出现的真实缺口仍然只能通过
/// 「显式登记 + 写明数据源原因」进入，同时「例外一旦满足就失败」的反向检查仍然生效。
const COVERAGE_EXCEPTIONS: &[ExceptionGroup] = &[];

fn exception_index() -> BTreeMap<&'static str, &'static str> {
    let mut index = BTreeMap::new();
    for group in COVERAGE_EXCEPTIONS {
        for code in group.codes {
            assert!(
                index.insert(*code, group.reason).is_none(),
                "{code} 在多重例外组里重复出现"
            );
        }
    }
    index
}

#[test]
fn every_country_has_a_half_degree_land_cell() {
    let (asset, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    let level = asset
        .level_with_cell_deg(500)
        .expect("资产必须包含 0.5° 档");

    let mut cells = vec![0u32; meta.countries.len()];
    let mut land_cells = 0u32;
    let mut no_country_cells = 0u32;
    for y in 0..level.height {
        for x in 0..level.width {
            if !level.is_land(x, y).expect("坐标在网格内") {
                continue;
            }
            land_cells += 1;
            let value = level.country_index(x, y).expect("坐标在网格内");
            if value == LAND_NO_COUNTRY {
                no_country_cells += 1;
                continue;
            }
            assert!(
                value >= COUNTRY_BASE,
                "陆地格 ({x},{y}) 的 country_idx={value} 既不是无国陆地也不是国家"
            );
            let index = usize::from(value - COUNTRY_BASE);
            assert!(
                index < meta.countries.len(),
                "陆地格 ({x},{y}) 的 country_idx={value} 超出国家表 {} 项",
                meta.countries.len()
            );
            cells[index] += 1;
        }
    }
    assert_eq!(
        land_cells,
        cells.iter().sum::<u32>() + no_country_cells,
        "陆地格数必须等于各国格数加无国陆地格数"
    );

    let exceptions = exception_index();
    let mut failures: Vec<String> = Vec::new();
    let mut covered = 0usize;
    let mut excepted = 0usize;
    for (index, code) in meta.countries.iter().enumerate() {
        if cells[index] > 0 {
            covered += 1;
            if let Some(reason) = exceptions.get(code.as_str()) {
                failures.push(format!(
                    "{code} 已在例外清单中（{reason}），但 0.5° 档已有 {} 个陆地格，例外清单必须收窄",
                    cells[index]
                ));
            }
            continue;
        }
        if exceptions.contains_key(code.as_str()) {
            excepted += 1;
            continue;
        }
        failures.push(format!(
            "{code}（国家表第 {index} 项）在 0.5° 档没有任何陆地格"
        ));
    }
    for code in exceptions.keys() {
        if !meta.countries.iter().any(|country| country == code) {
            failures.push(format!(
                "例外清单中的 {code} 不在 meta.countries 里，理由不成立"
            ));
        }
    }

    for level_report in &asset.levels {
        let tag = level_report.cell_deg_milli;
        let mut land = 0u32;
        let mut no_country = 0u32;
        for y in 0..level_report.height {
            for x in 0..level_report.width {
                if level_report.is_land(x, y).expect("坐标在网格内") {
                    land += 1;
                    if level_report.country_index(x, y).expect("坐标在网格内") == LAND_NO_COUNTRY
                    {
                        no_country += 1;
                    }
                }
            }
        }
        println!("{tag}‰ 档：陆地格 {land} 格，其中无国陆地格 {no_country} 格");
    }
    println!(
        "0.5° 档国家覆盖：国家 {} 项，有陆地格 {} 项，例外 {} 项",
        meta.countries.len(),
        covered,
        excepted
    );

    assert!(
        failures.is_empty(),
        "0.5° 档国家覆盖失败 {} 项：\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(covered + excepted, meta.countries.len());
}
