//! 地名库预处理：GeoNames + Natural Earth → 紧凑 postcard 资产。
//!
//! 输入目录（`data/cache`，已被 .gitignore 忽略）：
//! - `cities15000.zip`（GeoNames 人口 > 15000 或首都）
//! - `countryInfo.txt`
//! - `admin1CodesASCII.txt`
//! - `alternateNamesV2.zip`（或 `alternateNames.zip`）
//! - `ne_50m_admin_0_countries.geojson`（Natural Earth 国家中心与中文名）
//! - `ne_10m_populated_places.geojson`（Natural Earth 首都/主要城市，含中文名）
//!
//! 预处理只读取本地文件，不联网；输出排序与编码完全确定。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::error::{GeoError, GeoResult};
use crate::fold::{bucket_key, fold, has_cjk};
use crate::model::{
    ALIAS_ALTERNATE, ALIAS_CANONICAL_EN, ALIAS_CANONICAL_ZH, Admin1Record, AliasEntry, AliasTarget,
    AliasText, CityRecord, CountryRecord, GAZETTEER_SCHEMA, Gazetteer, LANG_EN, LANG_ZH, NameBlob,
    TEXT_CJK, TEXT_RISKY,
};
use pinfall_types::round4;

/// 预处理统计。
#[derive(Debug, Clone)]
pub struct PrepStats {
    /// 国家数。
    pub countries: usize,
    /// 一级行政区数。
    pub admin1: usize,
    /// 城市数。
    pub cities: usize,
    /// 别名文本数。
    pub alias_texts: usize,
    /// 别名条目数。
    pub alias_entries: usize,
    /// 输出字节数。
    pub bytes: usize,
}

const ALIAS_CACHE: &str = "geo_alts.v1.tsv";
const MAX_CITY_ALIASES: usize = 8;
const MAX_COUNTRY_ALIASES: usize = 12;
const MAX_ADMIN1_ALIASES: usize = 4;
const MAX_ALIAS_CHARS: usize = 96;
/// Natural Earth 补充首都使用的保留编号起点（GeoNames 现有编号远小于此值）。
const NE_SUPPLEMENT_ID_BASE: i64 = 9_000_000_000;

/// 常见英文单词同时也是地名：必须依赖上下文才可信。
const RISKY_WORDS: &[&str] = &[
    "best",
    "big",
    "boulder",
    "central",
    "coffee",
    "east",
    "enterprise",
    "ever",
    "globe",
    "hope",
    "independence",
    "less",
    "liberty",
    "little",
    "long",
    "mobile",
    "more",
    "new",
    "nice",
    "north",
    "old",
    "orange",
    "reading",
    "rust",
    "sale",
    "short",
    "snowflake",
    "south",
    "split",
    "superior",
    "surprise",
    "union",
    "west",
    "why",
    // 中文通用词：作为地名极易在复合词中误命中，必须有区域上下文才采纳。
    "东方",
    "中心",
    "光明",
    "团结",
    "和平",
    "城东",
    "城北",
    "城南",
    "城西",
    "城区",
    "城关",
    "大桥",
    "小河",
    "山口",
    "希望",
    "幸福",
    "建设",
    "新城",
    "新区",
    "河口",
    "石桥",
    "胜利",
    "自由",
    "长河",
    "高山",
    "友谊",
    "发展",
    "北方",
    "南方",
    "西方",
];

/// 执行预处理并写出资产。
pub fn run(input: &Path, out: &Path, refresh: bool) -> GeoResult<PrepStats> {
    if !input.is_dir() {
        return Err(GeoError::Prep(format!(
            "输入目录不存在：{}",
            input.display()
        )));
    }

    let mut countries = load_countries(input)?;
    let (mut admin1, admin1_by_code) = load_admin1(input, &countries)?;
    let mut cities = load_cities(input, &countries, &admin1_by_code)?;

    let needed = needed_geoname_ids(&countries, &admin1, &cities);
    let mut alternates = load_alternate_names(input, &needed, refresh)?;

    let ne_countries = load_ne_countries(input)?;
    apply_ne_countries(&mut countries, &ne_countries);

    apply_ne_places(input, &mut countries, &mut admin1, &mut cities)?;

    attach_alternates(&mut countries, &mut admin1, &mut cities, &mut alternates);
    finalize_names(&mut countries, &mut admin1, &mut cities, &ne_countries);
    assign_capitals(&mut countries, &cities);
    assign_country_coords(&mut countries, &cities);

    let gazetteer = build_gazetteer(&countries, &admin1, &cities)?;
    gazetteer.validate()?;
    let bytes = gazetteer.encode()?;

    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out, &bytes)?;

    Ok(PrepStats {
        countries: gazetteer.countries.len(),
        admin1: gazetteer.admin1.len(),
        cities: gazetteer.cities.len(),
        alias_texts: gazetteer.alias_texts.len(),
        alias_entries: gazetteer.alias_entries.len(),
        bytes: bytes.len(),
    })
}

#[derive(Debug, Clone)]
struct AltName {
    text: String,
    lang: u8,
    rank: u8,
    preferred: bool,
    short: bool,
    historic: bool,
}

#[derive(Debug, Clone)]
struct CountryDraft {
    code: String,
    iso3: String,
    name_en: String,
    name_zh: String,
    capital_name: String,
    population: u64,
    tld: String,
    languages: String,
    geonameid: Option<i64>,
    lat: f32,
    lon: f32,
    has_ne_coords: bool,
    alts: Vec<AltName>,
    capital_id: Option<i64>,
}

#[derive(Debug, Clone)]
struct Admin1Draft {
    country: String,
    code: String,
    name_en: String,
    name_zh: String,
    geonameid: Option<i64>,
    alts: Vec<AltName>,
}

#[derive(Debug, Clone)]
struct CityDraft {
    id: i64,
    country: String,
    admin1: Option<usize>,
    name_en: String,
    name_zh: String,
    lat: f32,
    lon: f32,
    population: u32,
    capital: bool,
    alts: Vec<AltName>,
}

#[derive(Debug, Clone)]
struct NeCountry {
    name_zh: String,
    lat: f32,
    lon: f32,
    population: u64,
}

#[derive(Debug, Clone)]
struct NePlace {
    geonameid: Option<i64>,
    name: String,
    name_en: String,
    name_ascii: String,
    name_zh: String,
    name_zht: String,
    capital: bool,
    iso2: String,
    iso3: String,
    admin1: String,
    lat: f64,
    lon: f64,
    population: u32,
}

// ---------------------------------------------------------------- GeoNames

fn load_countries(input: &Path) -> GeoResult<BTreeMap<String, CountryDraft>> {
    let path = input.join("countryInfo.txt");
    let text = read_text(&path)?;
    let mut countries = BTreeMap::new();

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 17 {
            return Err(GeoError::Prep(format!(
                "countryInfo.txt:{} 字段不足（{}）",
                line_no + 1,
                cols.len()
            )));
        }
        let code = cols[0].trim().to_ascii_uppercase();
        if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) {
            continue;
        }
        let draft = CountryDraft {
            code: code.clone(),
            iso3: cols[1].trim().to_ascii_uppercase(),
            name_en: cols[4].trim().to_owned(),
            name_zh: String::new(),
            capital_name: cols[5].trim().to_owned(),
            population: cols[7].trim().parse().unwrap_or(0),
            tld: normalize_tld(cols[9]),
            languages: cols[15].trim().to_owned(),
            geonameid: cols[16].trim().parse().ok(),
            lat: 0.0,
            lon: 0.0,
            has_ne_coords: false,
            alts: Vec::new(),
            capital_id: None,
        };
        if draft.name_en.is_empty() {
            return Err(GeoError::Prep(format!(
                "countryInfo.txt:{} 国家名为空",
                line_no + 1
            )));
        }
        countries.insert(code, draft);
    }

    if countries.is_empty() {
        return Err(GeoError::Prep("countryInfo.txt 没有国家记录".to_owned()));
    }
    Ok(countries)
}

fn load_admin1(
    input: &Path,
    countries: &BTreeMap<String, CountryDraft>,
) -> GeoResult<(Vec<Admin1Draft>, BTreeMap<String, usize>)> {
    let path = input.join("admin1CodesASCII.txt");
    let text = read_text(&path)?;
    let mut admin1 = Vec::new();
    let mut by_code = BTreeMap::new();

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            return Err(GeoError::Prep(format!(
                "admin1CodesASCII.txt:{} 字段不足",
                line_no + 1
            )));
        }
        let code = cols[0].trim();
        let Some((country, _)) = code.split_once('.') else {
            continue;
        };
        if !countries.contains_key(country) {
            continue;
        }
        let index = admin1.len();
        admin1.push(Admin1Draft {
            country: country.to_owned(),
            code: code.to_owned(),
            name_en: cols[1].trim().to_owned(),
            name_zh: String::new(),
            geonameid: cols[3].trim().parse().ok(),
            alts: Vec::new(),
        });
        by_code.insert(code.to_owned(), index);
    }

    Ok((admin1, by_code))
}

fn load_cities(
    input: &Path,
    countries: &BTreeMap<String, CountryDraft>,
    admin1_by_code: &BTreeMap<String, usize>,
) -> GeoResult<Vec<CityDraft>> {
    let entry = zip_entry(input, "cities15000.zip")?;
    let file = File::open(&entry.path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let name = text_entry_name(&mut archive, "cities15000")?;
    let reader = archive.by_name(&name)?;
    let reader = BufReader::new(reader);

    let mut cities = Vec::new();
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    for (line_no, line) in reader.lines().enumerate() {
        let line = line?;
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 15 {
            return Err(GeoError::Prep(format!(
                "cities15000:{} 字段不足（{}）",
                line_no + 1,
                cols.len()
            )));
        }
        let id: i64 = cols[0]
            .trim()
            .parse()
            .map_err(|_| GeoError::Prep(format!("cities15000:{} 编号非法", line_no + 1)))?;
        if id <= 0 || !seen.insert(id) {
            continue;
        }
        let country = cols[8].trim().to_ascii_uppercase();
        if !countries.contains_key(&country) {
            continue;
        }
        let lat = parse_coord(cols[4], "纬度", line_no + 1)?;
        let lon = parse_coord(cols[5], "经度", line_no + 1)?;
        let admin1_code = cols[10].trim();
        let admin1 = if admin1_code.is_empty() {
            None
        } else {
            admin1_by_code
                .get(&format!("{country}.{admin1_code}"))
                .copied()
        };
        let name_en = cols[1].trim();
        if name_en.is_empty() {
            return Err(GeoError::Prep(format!(
                "cities15000:{} 城市名为空",
                line_no + 1
            )));
        }
        cities.push(CityDraft {
            id,
            country,
            admin1,
            name_en: name_en.to_owned(),
            name_zh: String::new(),
            lat,
            lon,
            population: cols[14].trim().parse().unwrap_or(0),
            capital: false,
            alts: Vec::new(),
        });
    }

    if cities.is_empty() {
        return Err(GeoError::Prep("cities15000 没有城市记录".to_owned()));
    }
    Ok(cities)
}

fn needed_geoname_ids(
    countries: &BTreeMap<String, CountryDraft>,
    admin1: &[Admin1Draft],
    cities: &[CityDraft],
) -> BTreeSet<i64> {
    let mut needed = BTreeSet::new();
    for country in countries.values() {
        if let Some(id) = country.geonameid {
            needed.insert(id);
        }
    }
    for admin in admin1 {
        if let Some(id) = admin.geonameid {
            needed.insert(id);
        }
    }
    for city in cities {
        needed.insert(city.id);
    }
    needed
}

// ------------------------------------------------------- alternate names

fn load_alternate_names(
    input: &Path,
    needed: &BTreeSet<i64>,
    refresh: bool,
) -> GeoResult<BTreeMap<i64, Vec<AltName>>> {
    let cache = input.join(ALIAS_CACHE);
    if cache.exists() && !refresh {
        return read_alias_cache(&cache);
    }

    let entry = zip_entry_any(input, &["alternateNamesV2.zip", "alternateNames.zip"])?;
    let file = File::open(&entry.path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let name = text_entry_name(&mut archive, "alternateNames")?;
    let reader = archive.by_name(&name)?;
    let mut reader = BufReader::new(reader);

    let mut writer = BufWriter::new(File::create(&cache)?);
    let mut map: BTreeMap<i64, Vec<AltName>> = BTreeMap::new();
    let mut line = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 8 {
            continue;
        }
        let Ok(id) = cols[1].trim().parse::<i64>() else {
            continue;
        };
        if !needed.contains(&id) {
            continue;
        }
        let Some((lang, rank)) = language_rank(cols[2].trim()) else {
            continue;
        };
        let text = cols[3].trim();
        if !valid_alias_text(text) {
            continue;
        }
        let preferred = cols[4].trim() == "1";
        let short = cols[5].trim() == "1";
        let historic = cols[7].trim() == "1";
        writeln!(
            writer,
            "{id}\t{lang}\t{rank}\t{}\t{}\t{text}",
            u8::from(preferred),
            u8::from(historic)
        )?;
        map.entry(id).or_default().push(AltName {
            text: text.to_owned(),
            lang,
            rank,
            preferred,
            short,
            historic,
        });
    }
    writer.flush()?;

    Ok(map)
}

fn read_alias_cache(path: &Path) -> GeoResult<BTreeMap<i64, Vec<AltName>>> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut map: BTreeMap<i64, Vec<AltName>> = BTreeMap::new();
    for line in reader.lines() {
        let line = line?;
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 6 {
            continue;
        }
        let Ok(id) = cols[0].parse::<i64>() else {
            continue;
        };
        let Ok(lang) = cols[1].parse::<u8>() else {
            continue;
        };
        let Ok(rank) = cols[2].parse::<u8>() else {
            continue;
        };
        let preferred = cols[3] == "1";
        let historic = cols[4] == "1";
        map.entry(id).or_default().push(AltName {
            text: cols[5].to_owned(),
            lang,
            rank,
            preferred,
            short: false,
            historic,
        });
    }
    Ok(map)
}

fn language_rank(raw: &str) -> Option<(u8, u8)> {
    let value = raw.trim().to_ascii_lowercase().replace('_', "-");
    if value.is_empty() {
        return None;
    }
    if value == "en" || value.starts_with("en-") {
        return Some((LANG_EN, 0));
    }
    let rank = match value.as_str() {
        "zh-hans" | "zh-cn" | "zh-sg" | "zh-my" => 0,
        "zh" => 1,
        "zh-hant" | "zh-tw" | "zh-hk" | "zh-mo" => 2,
        "cmn" | "yue" | "wuu" | "hak" | "nan" => 3,
        _ if value.starts_with("zh-") => 4,
        _ => return None,
    };
    Some((LANG_ZH, rank))
}

// ---------------------------------------------------------------- Natural Earth

fn load_ne_countries(input: &Path) -> GeoResult<BTreeMap<String, NeCountry>> {
    let path = input.join("ne_50m_admin_0_countries.geojson");
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = read_text(&path)?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let mut map = BTreeMap::new();
    let Some(features) = value.get("features").and_then(|value| value.as_array()) else {
        return Ok(map);
    };
    for feature in features {
        let Some(props) = feature.get("properties") else {
            continue;
        };
        let iso = props
            .get("ISO_A2_EH")
            .and_then(|value| value.as_str())
            .filter(|value| *value != "-99")
            .or_else(|| props.get("ISO_A2").and_then(|value| value.as_str()))
            .map(str::trim)
            .map(str::to_ascii_uppercase);
        let Some(iso) = iso.filter(|value| value.len() == 2 && value != "-99") else {
            continue;
        };
        let name_zh = props
            .get("NAME_ZH")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        let lat = props
            .get("LABEL_Y")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        let lon = props
            .get("LABEL_X")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        let population = props
            .get("POP_EST")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        map.insert(
            iso,
            NeCountry {
                name_zh,
                lat: lat as f32,
                lon: lon as f32,
                population,
            },
        );
    }
    Ok(map)
}

fn apply_ne_countries(
    countries: &mut BTreeMap<String, CountryDraft>,
    ne: &BTreeMap<String, NeCountry>,
) {
    for (code, draft) in countries.iter_mut() {
        if let Some(record) = ne.get(code) {
            if draft.name_zh.is_empty() && !record.name_zh.trim().is_empty() {
                draft.name_zh = record.name_zh.trim().to_owned();
            }
            if record.lat.is_finite() && record.lon.is_finite() {
                draft.lat = record.lat;
                draft.lon = record.lon;
                draft.has_ne_coords = true;
            }
            if draft.population == 0 {
                draft.population = record.population;
            }
        }
    }
}

fn apply_ne_places(
    input: &Path,
    countries: &mut BTreeMap<String, CountryDraft>,
    admin1: &mut Vec<Admin1Draft>,
    cities: &mut Vec<CityDraft>,
) -> GeoResult<()> {
    let path = input.join("ne_10m_populated_places.geojson");
    if !path.exists() {
        return Ok(());
    }
    let text = read_text(&path)?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let Some(features) = value.get("features").and_then(|value| value.as_array()) else {
        return Ok(());
    };

    let iso3_to_iso2: BTreeMap<String, String> = countries
        .values()
        .filter(|country| !country.iso3.is_empty())
        .map(|country| (country.iso3.clone(), country.code.clone()))
        .collect();
    let mut by_id: BTreeMap<i64, usize> = cities
        .iter()
        .enumerate()
        .map(|(index, city)| (city.id, index))
        .collect();
    let mut admin1_index: BTreeMap<(String, String), usize> = admin1
        .iter()
        .enumerate()
        .map(|(index, admin)| ((admin.country.clone(), fold(&admin.name_en)), index))
        .collect();

    let mut supplemental: Vec<NePlace> = Vec::new();
    for feature in features {
        let Some(props) = feature.get("properties") else {
            continue;
        };
        let place = NePlace {
            geonameid: json_u64(props, "GEONAMESID")
                .try_into()
                .ok()
                .filter(|id| *id > 0),
            name: json_str(props, "NAME").trim().to_owned(),
            name_en: json_str(props, "NAME_EN").trim().to_owned(),
            name_ascii: json_str(props, "NAMEASCII").trim().to_owned(),
            name_zh: json_str(props, "NAME_ZH").trim().to_owned(),
            name_zht: json_str(props, "NAME_ZHT").trim().to_owned(),
            capital: json_u64(props, "ADM0CAP") == 1,
            iso2: json_str(props, "ISO_A2").to_ascii_uppercase(),
            iso3: json_str(props, "ADM0_A3").to_ascii_uppercase(),
            admin1: json_str(props, "ADM1NAME").trim().to_owned(),
            lat: json_f64(props, "LATITUDE"),
            lon: json_f64(props, "LONGITUDE"),
            population: json_u64(props, "POP_MAX").min(u64::from(u32::MAX)) as u32,
        };
        let iso = if place.iso2.len() == 2 && place.iso2 != "-99" {
            place.iso2.clone()
        } else {
            iso3_to_iso2.get(&place.iso3).cloned().unwrap_or_default()
        };
        if !countries.contains_key(&iso) {
            continue;
        }

        if let Some(id) = place.geonameid {
            if let Some(&index) = by_id.get(&id) {
                if cities[index].country != iso {
                    continue;
                }
                enrich_city(&mut cities[index], &place, &iso, admin1, &mut admin1_index);
                continue;
            }
            let name_en = if place.name_en.is_empty() {
                place.name.clone()
            } else {
                place.name_en.clone()
            };
            if name_en.is_empty() || !place.lat.is_finite() || !place.lon.is_finite() {
                continue;
            }
            let name_zh = if place.name_zh.is_empty() {
                name_en.clone()
            } else {
                place.name_zh.clone()
            };
            let admin = if place.admin1.is_empty() {
                None
            } else {
                Some(ensure_admin1(
                    admin1,
                    &mut admin1_index,
                    &iso,
                    &place.admin1,
                ))
            };
            let mut alts = Vec::new();
            push_alt(&mut alts, &place.name_zht, LANG_ZH, 2, false);
            push_alt(&mut alts, &place.name_ascii, LANG_EN, 0, false);
            cities.push(CityDraft {
                id,
                country: iso,
                admin1: admin,
                name_en,
                name_zh,
                lat: place.lat as f32,
                lon: place.lon as f32,
                population: place.population,
                capital: place.capital,
                alts,
            });
            by_id.insert(id, cities.len() - 1);
            continue;
        }

        if place.capital && !place.name.is_empty() {
            supplemental.push(place);
        }
    }

    supplemental.sort_by(|left, right| {
        left.iso2
            .cmp(&right.iso2)
            .then_with(|| left.name.cmp(&right.name))
    });
    for (slot, place) in supplemental.into_iter().enumerate() {
        let iso = if place.iso2.len() == 2 && place.iso2 != "-99" {
            place.iso2.clone()
        } else {
            iso3_to_iso2.get(&place.iso3).cloned().unwrap_or_default()
        };
        if !countries.contains_key(&iso) {
            continue;
        }
        let folded = fold(&place.name);
        if cities
            .iter()
            .any(|city| city.country == iso && fold(&city.name_en) == folded)
        {
            continue;
        }
        let admin = if place.admin1.is_empty() {
            None
        } else {
            Some(ensure_admin1(
                admin1,
                &mut admin1_index,
                &iso,
                &place.admin1,
            ))
        };
        let mut alts = Vec::new();
        push_alt(&mut alts, &place.name_zht, LANG_ZH, 2, false);
        push_alt(&mut alts, &place.name_ascii, LANG_EN, 0, false);
        cities.push(CityDraft {
            id: NE_SUPPLEMENT_ID_BASE + slot as i64,
            country: iso,
            admin1: admin,
            name_en: place.name.clone(),
            name_zh: if place.name_zh.is_empty() {
                place.name.clone()
            } else {
                place.name_zh.clone()
            },
            lat: place.lat as f32,
            lon: place.lon as f32,
            population: place.population,
            capital: true,
            alts,
        });
    }

    // 国家中心坐标兜底由首都补齐。
    let city_lookup: BTreeMap<&str, &CityDraft> = cities
        .iter()
        .filter(|city| city.capital)
        .map(|city| (city.country.as_str(), city))
        .collect();
    for (code, country) in countries.iter_mut() {
        if !country.has_ne_coords
            && let Some(city) = city_lookup.get(code.as_str())
        {
            country.lat = city.lat;
            country.lon = city.lon;
            country.has_ne_coords = true;
        }
    }

    Ok(())
}

fn enrich_city(
    city: &mut CityDraft,
    place: &NePlace,
    iso: &str,
    admin1: &mut Vec<Admin1Draft>,
    admin1_index: &mut BTreeMap<(String, String), usize>,
) {
    if place.capital {
        city.capital = true;
    }
    if city.admin1.is_none() && !place.admin1.is_empty() {
        city.admin1 = Some(ensure_admin1(admin1, admin1_index, iso, &place.admin1));
    }
    push_alt(&mut city.alts, &place.name_zh, LANG_ZH, 0, true);
    push_alt(&mut city.alts, &place.name_zht, LANG_ZH, 2, false);
    push_alt(&mut city.alts, &place.name_ascii, LANG_EN, 0, false);
    push_alt(&mut city.alts, &place.name_en, LANG_EN, 0, false);
}

fn push_alt(alts: &mut Vec<AltName>, text: &str, lang: u8, rank: u8, preferred: bool) {
    if text.is_empty() || !valid_alias_text(text) {
        return;
    }
    let folded = fold(text);
    if alts
        .iter()
        .any(|alt| alt.lang == lang && fold(&alt.text) == folded)
    {
        return;
    }
    alts.push(AltName {
        text: text.to_owned(),
        lang,
        rank,
        preferred,
        short: false,
        historic: false,
    });
}

fn json_str<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(|value| value.as_str())
        .unwrap_or("")
}

fn json_u64(value: &serde_json::Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(|value| {
            value
                .as_u64()
                .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
        })
        .unwrap_or(0)
}

fn json_f64(value: &serde_json::Value, key: &str) -> f64 {
    value
        .get(key)
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        })
        .unwrap_or(0.0)
}

fn ensure_admin1(
    admin1: &mut Vec<Admin1Draft>,
    index: &mut BTreeMap<(String, String), usize>,
    country: &str,
    name: &str,
) -> usize {
    let key = (country.to_owned(), fold(name));
    if let Some(&existing) = index.get(&key) {
        return existing;
    }
    let slot = admin1.len();
    admin1.push(Admin1Draft {
        country: country.to_owned(),
        code: format!("{country}.{name}"),
        name_en: name.to_owned(),
        name_zh: String::new(),
        geonameid: None,
        alts: Vec::new(),
    });
    index.insert(key, slot);
    slot
}

// ---------------------------------------------------------------- merge

fn attach_alternates(
    countries: &mut BTreeMap<String, CountryDraft>,
    admin1: &mut [Admin1Draft],
    cities: &mut [CityDraft],
    alternates: &mut BTreeMap<i64, Vec<AltName>>,
) {
    for country in countries.values_mut() {
        if let Some(id) = country.geonameid
            && let Some(extra) = alternates.remove(&id)
        {
            country.alts.extend(extra);
        }
    }
    for admin in admin1 {
        if let Some(id) = admin.geonameid
            && let Some(extra) = alternates.remove(&id)
        {
            admin.alts.extend(extra);
        }
    }
    for city in cities {
        if let Some(extra) = alternates.remove(&city.id) {
            city.alts.extend(extra);
        }
    }
}

fn finalize_names(
    countries: &mut BTreeMap<String, CountryDraft>,
    admin1: &mut [Admin1Draft],
    cities: &mut [CityDraft],
    ne_countries: &BTreeMap<String, NeCountry>,
) {
    for (code, country) in countries.iter_mut() {
        let chosen = best_zh(&country.alts)
            .or_else(|| {
                ne_countries
                    .get(code)
                    .map(|record| record.name_zh.trim().to_owned())
                    .filter(|name| !name.is_empty())
            })
            .or_else(|| {
                country
                    .alts
                    .iter()
                    .find(|alt| alt.lang == LANG_ZH)
                    .map(|alt| alt.text.clone())
            })
            .unwrap_or_else(|| country.name_en.clone());
        country.name_zh = chosen;
    }
    for admin in admin1 {
        admin.name_zh = best_zh(&admin.alts).unwrap_or_else(|| admin.name_en.clone());
    }
    for city in cities {
        city.name_zh = best_zh(&city.alts).unwrap_or_else(|| city.name_en.clone());
    }
}

fn best_zh(alts: &[AltName]) -> Option<String> {
    let mut candidates: Vec<&AltName> = alts.iter().filter(|alt| alt.lang == LANG_ZH).collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|left, right| {
        left.historic
            .cmp(&right.historic)
            .then(left.rank.cmp(&right.rank))
            .then_with(|| right.preferred.cmp(&left.preferred))
            .then_with(|| right.short.cmp(&left.short))
            .then_with(|| left.text.cmp(&right.text))
    });
    candidates.first().map(|alt| alt.text.clone())
}

fn assign_capitals(countries: &mut BTreeMap<String, CountryDraft>, cities: &[CityDraft]) {
    for (code, country) in countries.iter_mut() {
        let candidates: Vec<&CityDraft> =
            cities.iter().filter(|city| city.country == *code).collect();
        let capital = candidates
            .iter()
            .copied()
            .filter(|city| city.capital)
            .max_by_key(|city| city.population)
            .or_else(|| {
                let target = fold(&country.capital_name);
                if target.is_empty() {
                    return None;
                }
                candidates
                    .iter()
                    .copied()
                    .filter(|city| {
                        let name = fold(&city.name_en);
                        !name.is_empty()
                            && (name == target
                                || target.starts_with(&format!("{name} "))
                                || name.starts_with(&format!("{target} ")))
                    })
                    .max_by_key(|city| city.population)
            });
        if let Some(city) = capital {
            country.capital_id = Some(city.id);
        }
    }
}

fn assign_country_coords(countries: &mut BTreeMap<String, CountryDraft>, cities: &[CityDraft]) {
    let by_id: BTreeMap<i64, &CityDraft> = cities.iter().map(|city| (city.id, city)).collect();
    for country in countries.values_mut() {
        if country.has_ne_coords {
            continue;
        }
        if let Some(city) = country.capital_id.and_then(|id| by_id.get(&id)) {
            country.lat = city.lat;
            country.lon = city.lon;
            country.has_ne_coords = true;
        }
    }
}

// ---------------------------------------------------------------- build

fn build_gazetteer(
    countries: &BTreeMap<String, CountryDraft>,
    admin1: &[Admin1Draft],
    cities: &[CityDraft],
) -> GeoResult<Gazetteer> {
    let country_order: Vec<String> = countries.keys().cloned().collect();
    let country_index: BTreeMap<String, u16> = country_order
        .iter()
        .enumerate()
        .map(|(index, code)| (code.clone(), index as u16))
        .collect();

    let mut admin1_order: Vec<usize> = (0..admin1.len()).collect();
    admin1_order.sort_by(|left, right| {
        admin1[*left]
            .country
            .cmp(&admin1[*right].country)
            .then_with(|| admin1[*left].name_en.cmp(&admin1[*right].name_en))
            .then_with(|| admin1[*left].code.cmp(&admin1[*right].code))
    });
    let mut admin1_new: Vec<u32> = vec![0; admin1.len()];
    for (new_index, old_index) in admin1_order.iter().enumerate() {
        admin1_new[*old_index] = new_index as u32;
    }

    let mut city_order: Vec<usize> = (0..cities.len()).collect();
    city_order.sort_by_key(|index| cities[*index].id);
    let mut city_new: BTreeMap<i64, u32> = BTreeMap::new();
    for (new_index, old_index) in city_order.iter().enumerate() {
        city_new.insert(cities[*old_index].id, new_index as u32);
    }

    let mut names = NameBlob::default();
    let mut country_records = Vec::with_capacity(countries.len());
    for code in &country_order {
        let country = &countries[code];
        country_records.push(CountryRecord {
            code: code.clone(),
            name_en: names.add(&country.name_en),
            name_zh: names.add(&country.name_zh),
            capital: country.capital_id.and_then(|id| city_new.get(&id).copied()),
            population: country.population,
            lat: round4(country.lat),
            lon: round4(country.lon),
            tld: country.tld.clone(),
            languages: country.languages.clone(),
        });
    }

    let mut admin1_records = Vec::with_capacity(admin1_order.len());
    for index in &admin1_order {
        admin1_records.push(Admin1Record {
            country: country_index[&admin1[*index].country],
            code: names.add(&admin1[*index].code),
            name_en: names.add(&admin1[*index].name_en),
            name_zh: names.add(&admin1[*index].name_zh),
        });
    }

    let mut city_records = Vec::with_capacity(city_order.len());
    for index in &city_order {
        let city = &cities[*index];
        city_records.push(CityRecord {
            id: city.id,
            country: country_index[&city.country],
            admin1: city.admin1.map(|old| admin1_new[old]),
            name_en: names.add(&city.name_en),
            name_zh: names.add(&city.name_zh),
            lat: round4(city.lat),
            lon: round4(city.lon),
            population: city.population,
            capital: city.capital,
        });
    }

    let mut alias_map: BTreeMap<(String, AliasTarget, u8), u8> = BTreeMap::new();
    for code in &country_order {
        let country = &countries[code];
        let target = AliasTarget::Country(country_index[code]);
        add_place_aliases(
            &mut alias_map,
            &country.name_en,
            &country.name_zh,
            &country.alts,
            target,
            MAX_COUNTRY_ALIASES,
        );
    }
    for (new_index, old_index) in admin1_order.iter().enumerate() {
        let admin = &admin1[*old_index];
        add_place_aliases(
            &mut alias_map,
            &admin.name_en,
            &admin.name_zh,
            &admin.alts,
            AliasTarget::Admin1(new_index as u32),
            MAX_ADMIN1_ALIASES,
        );
    }
    for (new_index, old_index) in city_order.iter().enumerate() {
        let city = &cities[*old_index];
        add_place_aliases(
            &mut alias_map,
            &city.name_en,
            &city.name_zh,
            &city.alts,
            AliasTarget::City(new_index as u32),
            MAX_CITY_ALIASES,
        );
    }

    let mut alias_drafts: Vec<AliasDraft> = alias_map
        .into_iter()
        .map(|((text, target, lang), kind)| {
            let key = bucket_key(&text);
            let flags = alias_flags(&text);
            AliasDraft {
                text,
                key,
                flags,
                kind,
                lang,
                target,
            }
        })
        .collect();
    alias_drafts.sort_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then_with(|| right.text.len().cmp(&left.text.len()))
            .then_with(|| left.text.cmp(&right.text))
            .then_with(|| left.target.cmp(&right.target))
            .then_with(|| left.lang.cmp(&right.lang))
            .then_with(|| left.kind.cmp(&right.kind))
    });

    let (alias_blob, alias_texts, alias_entries) = pack_aliases(&alias_drafts)?;

    Ok(Gazetteer {
        schema: GAZETTEER_SCHEMA,
        source: "geonames:cities15000+alternateNamesV2+countryInfo+admin1;naturalearth:5.1.2"
            .to_owned(),
        countries: country_records,
        admin1: admin1_records,
        cities: city_records,
        name_blob: names.into_string(),
        alias_blob,
        alias_texts,
        alias_entries,
    })
}

fn add_place_aliases(
    map: &mut BTreeMap<(String, AliasTarget, u8), u8>,
    name_en: &str,
    name_zh: &str,
    alts: &[AltName],
    target: AliasTarget,
    limit: usize,
) {
    let folded_en = fold(name_en);
    if valid_folded_alias(&folded_en) {
        insert_alias(map, folded_en.clone(), ALIAS_CANONICAL_EN, LANG_EN, target);
    }
    let folded_zh = fold(name_zh);
    if name_zh != name_en && valid_folded_alias(&folded_zh) && folded_zh != folded_en {
        insert_alias(map, folded_zh.clone(), ALIAS_CANONICAL_ZH, LANG_ZH, target);
    }

    let mut ordered: Vec<&AltName> = alts.iter().collect();
    ordered.sort_by(|left, right| {
        left.historic
            .cmp(&right.historic)
            .then(left.rank.cmp(&right.rank))
            .then_with(|| right.preferred.cmp(&left.preferred))
            .then_with(|| right.short.cmp(&left.short))
            .then_with(|| left.text.cmp(&right.text))
    });

    let mut seen: BTreeSet<String> = BTreeSet::new();
    seen.insert(folded_en);
    seen.insert(folded_zh);
    let mut added = 0;
    for alt in ordered {
        if added >= limit {
            break;
        }
        let folded = fold(&alt.text);
        if !valid_folded_alias(&folded) || !seen.insert(folded.clone()) {
            continue;
        }
        insert_alias(map, folded, ALIAS_ALTERNATE, alt.lang, target);
        added += 1;
    }
}

fn insert_alias(
    map: &mut BTreeMap<(String, AliasTarget, u8), u8>,
    text: String,
    kind: u8,
    lang: u8,
    target: AliasTarget,
) {
    map.entry((text, target, lang))
        .and_modify(|existing| {
            if kind < *existing {
                *existing = kind;
            }
        })
        .or_insert(kind);
}

struct AliasDraft {
    text: String,
    key: u32,
    flags: u8,
    kind: u8,
    lang: u8,
    target: AliasTarget,
}

fn pack_aliases(drafts: &[AliasDraft]) -> GeoResult<(String, Vec<AliasText>, Vec<AliasEntry>)> {
    let mut blob = String::new();
    let mut texts = Vec::new();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < drafts.len() {
        let text = &drafts[index].text;
        let start = entries.len() as u32;
        let offset = blob.len() as u32;
        blob.push_str(text);

        let mut end = index;
        while end < drafts.len() && drafts[end].text == *text {
            entries.push(AliasEntry {
                kind: drafts[end].kind,
                lang: drafts[end].lang,
                target: drafts[end].target,
            });
            end += 1;
        }

        texts.push(AliasText {
            off: offset,
            len: u16::try_from(text.len())
                .map_err(|_| GeoError::Prep("别名长度超过 u16".to_owned()))?,
            key: drafts[index].key,
            flags: drafts[index].flags,
            entry_start: start,
            entry_end: entries.len() as u32,
        });
        index = end;
    }

    Ok((blob, texts, entries))
}

fn alias_flags(text: &str) -> u8 {
    let mut flags = 0;
    if has_cjk(text) {
        flags |= TEXT_CJK;
    }
    if !text.contains(' ') && RISKY_WORDS.contains(&text) {
        flags |= TEXT_RISKY;
    }
    flags
}

// ---------------------------------------------------------------- helpers

fn valid_alias_text(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_ALIAS_CHARS {
        return false;
    }
    if text.chars().any(|ch| ch.is_control()) {
        return false;
    }
    text.chars().any(|ch| ch.is_alphabetic())
}

fn valid_folded_alias(text: &str) -> bool {
    text.chars().count() >= 2 && text.len() >= 3 && text.len() <= MAX_ALIAS_CHARS
}

fn normalize_tld(raw: &str) -> String {
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty() {
        String::new()
    } else if value.starts_with('.') {
        value
    } else {
        format!(".{value}")
    }
}

fn parse_coord(raw: &str, field: &str, line: usize) -> GeoResult<f32> {
    let value: f32 = raw
        .trim()
        .parse()
        .map_err(|_| GeoError::Prep(format!("cities15000:{line} {field}非法：{raw:?}")))?;
    if !value.is_finite() {
        return Err(GeoError::Prep(format!(
            "cities15000:{line} {field}非有限：{raw:?}"
        )));
    }
    Ok(value)
}

fn read_text(path: &Path) -> GeoResult<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| GeoError::Prep(format!("读取 {} 失败：{error}", path.display())))?;
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned())
}

struct ZipEntry {
    path: PathBuf,
}

fn zip_entry(input: &Path, name: &str) -> GeoResult<ZipEntry> {
    let path = input.join(name);
    if !path.exists() {
        return Err(GeoError::Prep(format!("缺少输入文件：{}", path.display())));
    }
    Ok(ZipEntry { path })
}

fn zip_entry_any(input: &Path, names: &[&str]) -> GeoResult<ZipEntry> {
    for name in names {
        let path = input.join(name);
        if path.exists() {
            return Ok(ZipEntry { path });
        }
    }
    Err(GeoError::Prep(format!(
        "缺少输入文件：{}",
        names.join(" 或 ")
    )))
}

fn text_entry_name(archive: &mut zip::ZipArchive<File>, hint: &str) -> GeoResult<String> {
    let names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok())
        .map(|name| name.into_owned())
        .collect();
    names
        .into_iter()
        .find(|name| name.ends_with(".txt") && name.contains(hint))
        .or_else(|| {
            let names: Vec<String> = archive
                .file_names()
                .filter_map(|name| name.ok())
                .map(|name| name.into_owned())
                .collect();
            names.into_iter().find(|name| name.ends_with(".txt"))
        })
        .ok_or_else(|| GeoError::Prep(format!("ZIP 中没有 {hint} 文本条目")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_tags_are_ranked() {
        assert_eq!(language_rank("en"), Some((LANG_EN, 0)));
        assert_eq!(language_rank("zh-Hans"), Some((LANG_ZH, 0)));
        assert_eq!(language_rank("zh"), Some((LANG_ZH, 1)));
        assert_eq!(language_rank("zh_TW"), Some((LANG_ZH, 2)));
        assert_eq!(language_rank("de"), None);
    }

    #[test]
    fn alias_filters_reject_short_or_empty() {
        assert!(!valid_alias_text(""));
        assert!(!valid_alias_text("１２"));
        assert!(valid_alias_text("巴黎"));
        assert!(valid_folded_alias("nyc"));
        assert!(!valid_folded_alias("uk"));
    }

    #[test]
    fn risky_words_are_flagged() {
        assert_eq!(alias_flags("mobile"), TEXT_RISKY);
        assert_eq!(alias_flags("new york"), 0);
        assert_eq!(alias_flags("巴黎"), TEXT_CJK);
        assert_eq!(alias_flags("中心"), TEXT_CJK | TEXT_RISKY);
    }
}
