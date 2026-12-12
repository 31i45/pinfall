//! 地理覆盖硬断言（地理侧）：首府命中本国 + 每国至少一条城市记录且中英名非空。
//!
//! 首府坐标来自内嵌地名库：`capital` 标记的城市（Natural Earth
//! `ne_10m_populated_places` 的 `ADM0CAP` 标记）加上产品实际使用的
//! `CountryRecord::capital` 指定首府（部分国家两者不同，例如 Natural Earth 没有给
//! 圣地亚哥打标记）。地图来自已提交的 `assets/world.grid.v1.bin`（0.5° 档）。
//! 判定是严格的一对一：首府坐标所在的格子必须属于本国，**不做**「找邻近陆格」的
//! 容差放宽（渲染层为了落点稳定会在 4 格内找最近陆格，但覆盖断言不使用这个容差）。
//!
//! 例外清单按「数据源本身为什么做不到」分组，每个 ISO2 都显式列出：
//! - 争议/飞地：首府坐标在 Natural Earth 归属到另一方或「无国家归属」；
//! - 数据源缺失：地图国家表没有该属地、地名库没有首府坐标；
//! - 分辨率下限：国土不足 0.5° 单格覆盖率，本国在该档根本没有陆地格。
//!
//! 例外清单只允许收窄：任何一个例外国家若开始满足断言，测试硬失败。

use std::collections::BTreeMap;
use std::path::PathBuf;

use pinfall_geo::Gazetteer;
use pinfall_types::grid::{COUNTRY_BASE, CellKind, GridAsset, GridLevel, GridMeta};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_gazetteer() -> Gazetteer {
    Gazetteer::load_embedded().expect("内嵌地名库必须已生成且合法")
}

struct Map {
    level: GridLevel,
    countries: Vec<String>,
}

fn load_map() -> Map {
    let root = workspace_root();
    let asset_path = root.join("assets/world.grid.v1.bin");
    let bytes = std::fs::read(&asset_path)
        .unwrap_or_else(|error| panic!("读取 {} 失败：{error}", asset_path.display()));
    let asset = GridAsset::decode(&bytes).expect("已提交资产必须可解码");
    let level = asset
        .level_with_cell_deg(500)
        .expect("资产必须包含 0.5° 档")
        .clone();

    let meta_path = root.join("assets/world.grid.v1.meta.json");
    let raw = std::fs::read_to_string(&meta_path)
        .unwrap_or_else(|error| panic!("读取 {} 失败：{error}", meta_path.display()));
    let meta: GridMeta = serde_json::from_str(&raw).expect("解析资产元数据失败");
    Map {
        level,
        countries: meta.countries,
    }
}

/// 每国在 0.5° 档的陆地格数。
fn country_cell_counts(map: &Map) -> Vec<u32> {
    let mut cells = vec![0u32; map.countries.len()];
    for value in &map.level.country_idx {
        if *value < COUNTRY_BASE {
            continue;
        }
        if let Some(slot) = cells.get_mut(usize::from(*value - COUNTRY_BASE)) {
            *slot += 1;
        }
    }
    cells
}

/// 一组共享同一中文理由的国家；每个 ISO2 都显式写在 `codes` 里。
struct ExceptionGroup {
    /// 「数据源本身为什么满足不了这条断言」。
    reason: &'static str,
    /// 适用该理由的 ISO2。
    codes: &'static [&'static str],
    /// 该组国家在 0.5° 档必须只有 1 个陆地格（把「理由」与数据事实绑定）。
    single_cell: bool,
}

fn exception_index(
    groups: &'static [ExceptionGroup],
    label: &str,
) -> BTreeMap<&'static str, &'static str> {
    let mut index = BTreeMap::new();
    for group in groups {
        for code in group.codes {
            assert!(
                index.insert(*code, group.reason).is_none(),
                "{label}例外清单里 {code} 重复出现"
            );
        }
    }
    index
}

/// 首府命中例外（61 项，共 4 组）。
///
/// 相比引入「最小可见性」之前（96 项）收窄了 35 项：那些国家原先在本档整国没有陆地格，
/// 现在有了最小可见格，首府也随之命中本国。
const CAPITAL_EXCEPTIONS: &[ExceptionGroup] = &[
    ExceptionGroup {
        reason: "Natural Earth 1:50m 把该属地并入宗主国，地图国家表没有这个 ISO2，首府无法在地图上校验",
        codes: &["CC", "CX", "GF", "GI", "GP", "MQ", "RE", "SJ", "YT"],
        single_cell: false,
    },
    ExceptionGroup {
        reason: "地名库既没有 capital 标记的城市，也没有可匹配的指定首府（已撤销的国家代码、无人区、或不设首府的属地），拿不到首府坐标",
        codes: &[
            "AN", "AQ", "BQ", "BV", "CS", "EH", "GG", "HM", "IO", "MO", "TK", "UM",
        ],
        single_cell: false,
    },
    ExceptionGroup {
        reason: "国土不足 0.5° 单格覆盖率：本档只有最小可见性补出的一格（LABEL 标注点所在格），\
                 首府坐标落在另一格（海格、邻国格或同簇另一个微型属地）",
        codes: &[
            "AD", "AW", "CV", "FO", "IM", "KI", "LC", "MF", "MT", "MU", "MV", "PF", "PM", "PN",
            "PW", "ST", "SX", "TC", "VI", "WF", "WS",
        ],
        single_cell: true,
    },
    ExceptionGroup {
        reason: "首府位于海岸线、河口或国界，0.5° 单格的主导归属是海格或邻国；\
                 含耶路撒冷（Natural Earth 记为 PS）与尼科西亚（北塞无 ISO2，记无国家归属）",
        codes: &[
            "BS", "CD", "CF", "CY", "DJ", "DK", "FK", "GA", "IL", "JM", "LA", "LK", "LS", "PE",
            "PY", "QA", "TT", "VU", "ZA",
        ],
        single_cell: false,
    },
];

/// 城市记录例外（7 项，共 2 组）。
const CITY_EXCEPTIONS: &[ExceptionGroup] = &[
    ExceptionGroup {
        reason: "GeoNames countryInfo 保留的历史国家代码（2010 年已解体），城市表中没有对应记录",
        codes: &["AN", "CS"],
        single_cell: false,
    },
    ExceptionGroup {
        reason: "无人属地/无常住居民，GeoNames cities15000 与 Natural Earth populated places 都没有城市记录",
        codes: &["BV", "HM", "IO", "TK", "UM"],
        single_cell: false,
    },
];

#[test]
fn capitals_land_in_their_own_country_cell() {
    let gazetteer = load_gazetteer();
    let map = load_map();
    let exceptions = exception_index(CAPITAL_EXCEPTIONS, "首府");

    let mut failures: Vec<String> = Vec::new();
    let mut passed_countries = 0usize;
    let mut excepted_countries = 0usize;
    let mut checked_cities = 0usize;
    let mut capital_cities = 0usize;

    for (index, country) in gazetteer.countries.iter().enumerate() {
        // 检查对象 = 该国全部 `capital` 标记的城市 + 产品实际使用的
        // `CountryRecord::capital` 指定首府（后者可能来自「首府名就近匹配」，
        // 例如 Natural Earth 没有给 ADM0CAP 标记的国家），按 GeoNames 编号去重。
        let mut targets: Vec<&pinfall_geo::CityRecord> = gazetteer
            .cities
            .iter()
            .filter(|city| city.capital && usize::from(city.country) == index)
            .collect();
        if let Some(city_index) = country.capital {
            let city = gazetteer
                .cities
                .get(city_index as usize)
                .unwrap_or_else(|| panic!("{} 的首府下标 {city_index} 越界", country.code));
            if !targets.iter().any(|target| target.id == city.id) {
                targets.push(city);
            }
        }
        capital_cities += targets.len();

        let diagnosis = if targets.is_empty() {
            Some(format!(
                "国家表第 {index} 项 {} 既没有 capital 标记的城市，也没有指定首府",
                country.code
            ))
        } else {
            let misses: Vec<String> = targets
                .iter()
                .filter_map(|city| capital_diagnosis(&map, &gazetteer, country.code.as_str(), city))
                .collect();
            (!misses.is_empty()).then(|| misses.join("；"))
        };

        match diagnosis {
            None => {
                passed_countries += 1;
                checked_cities += targets.len();
                if let Some(reason) = exceptions.get(country.code.as_str()) {
                    failures.push(format!(
                        "{} 已在首府例外清单中（{reason}），但其首府已命中本国，例外清单必须收窄",
                        country.code
                    ));
                }
            }
            Some(reason) => {
                if exceptions.contains_key(country.code.as_str()) {
                    excepted_countries += 1;
                } else {
                    failures.push(reason);
                }
            }
        }
    }

    for code in exceptions.keys() {
        if !gazetteer
            .countries
            .iter()
            .any(|country| country.code == *code)
        {
            failures.push(format!("首府例外清单中的 {code} 不在地名库，理由不成立"));
        }
    }

    // 例外理由必须与数据事实一致：声明「本档只有 1 格」的组，其国家必须真的只有 1 格。
    let cells = country_cell_counts(&map);
    for group in CAPITAL_EXCEPTIONS.iter().filter(|group| group.single_cell) {
        for code in group.codes {
            let Some(index) = map.countries.iter().position(|country| country == code) else {
                continue;
            };
            if cells[index] != 1 {
                failures.push(format!(
                    "{code} 的例外理由要求 0.5° 档只有 1 个陆地格，实际 {} 格，理由与数据不符",
                    cells[index]
                ));
            }
        }
    }

    println!(
        "首府命中（0.5°）：地名库国家 {} 项，检查首府城市 {} 条；命中本国 {} 项 / {} 条，例外 {} 项",
        gazetteer.countries.len(),
        capital_cities,
        passed_countries,
        checked_cities,
        excepted_countries
    );

    assert!(
        failures.is_empty(),
        "首府命中失败 {} 项：\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(
        passed_countries + excepted_countries,
        gazetteer.countries.len()
    );
}

fn capital_diagnosis(
    map: &Map,
    gazetteer: &Gazetteer,
    code: &str,
    city: &pinfall_geo::CityRecord,
) -> Option<String> {
    let name_zh = gazetteer.name(city.name_zh);
    let name_en = gazetteer.name(city.name_en);
    if !map.countries.iter().any(|country| country == code) {
        return Some(format!(
            "{code} 不在地图国家表内，首府 {name_zh}（{name_en}）无法在地图上校验"
        ));
    }
    let Some((x, y)) = map.level.cell_at(city.lat, city.lon) else {
        return Some(format!(
            "{code} 首府 {name_zh}（{name_en}）({},{}) 落在网格之外",
            city.lat, city.lon
        ));
    };
    let at = format!(
        "{name_zh}（{name_en}）({},{lon}) 落在 ({x},{y})",
        city.lat,
        lon = city.lon
    );
    match map.level.cell_kind(x, y) {
        Err(error) => Some(format!("{code} 首府 {at} 的格非法：{error}")),
        Ok(CellKind::Country(hit)) if map.countries[usize::from(hit)] == code => None,
        Ok(CellKind::Country(hit)) => Some(format!(
            "{code} 首府 {at} 的 {} 格",
            map.countries[usize::from(hit)]
        )),
        Ok(CellKind::LandNoCountry) => Some(format!("{code} 首府 {at} 的陆地无国家格")),
        Ok(CellKind::Sea) => Some(format!("{code} 首府 {at} 的海洋格")),
    }
}

#[test]
fn every_country_has_a_named_city_record() {
    let gazetteer = load_gazetteer();
    let map = load_map();
    let exceptions = exception_index(CITY_EXCEPTIONS, "城市");

    let mut city_count = vec![0usize; gazetteer.countries.len()];
    let mut failures: Vec<String> = Vec::new();
    for city in &gazetteer.cities {
        let index = usize::from(city.country);
        city_count[index] += 1;
        let name_en = gazetteer.name(city.name_en);
        let name_zh = gazetteer.name(city.name_zh);
        if name_en.trim().is_empty() || name_zh.trim().is_empty() {
            failures.push(format!(
                "{}（GeoNames {}）中英名不全：en={name_en:?} zh={name_zh:?}",
                gazetteer.countries[index].code, city.id
            ));
        }
    }

    let mut covered = 0usize;
    let mut excepted = 0usize;
    for (index, country) in gazetteer.countries.iter().enumerate() {
        if city_count[index] > 0 {
            covered += 1;
            if let Some(reason) = exceptions.get(country.code.as_str()) {
                failures.push(format!(
                    "{} 已在城市例外清单中（{reason}），但已有 {} 条城市记录，例外清单必须收窄",
                    country.code, city_count[index]
                ));
            }
            continue;
        }
        if exceptions.contains_key(country.code.as_str()) {
            excepted += 1;
        } else {
            failures.push(format!("{} 在地名库中没有任何城市记录", country.code));
        }
    }
    for code in exceptions.keys() {
        if !gazetteer
            .countries
            .iter()
            .any(|country| country.code == *code)
        {
            failures.push(format!("城市例外清单中的 {code} 不在地名库，理由不成立"));
        }
    }
    // 地图国家表的每个国家都必须在地名库里，否则「每国至少一条城市」会漏测。
    for code in &map.countries {
        if !gazetteer
            .countries
            .iter()
            .any(|country| country.code == *code)
        {
            failures.push(format!(
                "{code} 在 meta.countries 里但不在内嵌地名库，地图与地名库国家集合不一致"
            ));
        }
    }

    println!(
        "城市记录：地名库国家 {} 项，城市 {} 条，admin1 {} 条；有城市记录的国家 {} 项，例外 {} 项",
        gazetteer.countries.len(),
        gazetteer.cities.len(),
        gazetteer.admin1.len(),
        covered,
        excepted
    );

    assert!(
        failures.is_empty(),
        "城市记录覆盖失败 {} 项：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
