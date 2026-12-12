//! 地名库内存模型与二进制加载。
//!
//! 资产使用 postcard 编码：记录按确定性顺序排列，别名文本集中存放在一个
//! UTF-8 blob 中，按 `(首 3 字节, 长度降序, 文本)` 排序，便于运行时二分分桶。

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{GeoError, GeoResult};
use crate::fold;

/// 当前地名库 schema。
pub const GAZETTEER_SCHEMA: u16 = 1;

/// 别名文本标记：含 CJK。
pub const TEXT_CJK: u8 = 1;
/// 别名文本标记：常见英文单词，必须结合上下文才可信。
pub const TEXT_RISKY: u8 = 2;

/// 别名类型：决定基础置信度。
pub const ALIAS_CANONICAL_EN: u8 = 0;
/// 中文官方名。
pub const ALIAS_CANONICAL_ZH: u8 = 1;
/// 其他别名（旧称、俗称、外文转写）。
pub const ALIAS_ALTERNATE: u8 = 2;

/// 完整地名库。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gazetteer {
    /// 恒为 [`GAZETTEER_SCHEMA`]。
    pub schema: u16,
    /// 数据来源说明（不含时间戳，保证字节可复现）。
    pub source: String,
    /// 国家，按 ISO2 升序。
    pub countries: Vec<CountryRecord>,
    /// 一级行政区，按 `(国家, 名称)` 升序。
    pub admin1: Vec<Admin1Record>,
    /// 城市，按 GeoNames 编号升序。
    pub cities: Vec<CityRecord>,
    /// 国家/行政区/城市名称拼接成的 UTF-8 blob，避免逐条字符串分配。
    pub name_blob: String,
    /// 全部别名文本拼接成的 UTF-8 blob。
    pub alias_blob: String,
    /// 别名文本表，按 `(分桶键, 字节长度降序, 文本)` 升序。
    pub alias_texts: Vec<AliasText>,
    /// 别名条目，按 `text_idx` 分组，组内按目标稳定排序。
    pub alias_entries: Vec<AliasEntry>,
}

/// 名称在 `Gazetteer::name_blob` 中的区间。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameRef {
    /// 字节偏移。
    pub off: u32,
    /// 字节长度。
    pub len: u32,
}

/// 构建 `Gazetteer::name_blob`：按写入顺序拼接，返回可序列化的区间。
#[derive(Debug, Default)]
pub struct NameBlob {
    text: String,
}

impl NameBlob {
    /// 追加一个名称并返回其区间。
    pub fn add(&mut self, value: &str) -> NameRef {
        let off = self.text.len() as u32;
        self.text.push_str(value);
        NameRef {
            off,
            len: value.len() as u32,
        }
    }

    /// 取出拼接后的 blob。
    pub fn into_string(self) -> String {
        self.text
    }
}

/// 国家记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CountryRecord {
    /// ISO 3166-1 alpha-2。
    pub code: String,
    /// 英文名。
    pub name_en: NameRef,
    /// 中文名（缺失时回退英文名）。
    pub name_zh: NameRef,
    /// 首都城市在 `cities` 中的下标。
    pub capital: Option<u32>,
    /// 人口。
    pub population: u64,
    /// 代表坐标纬度。
    pub lat: f32,
    /// 代表坐标经度。
    pub lon: f32,
    /// 国家顶级域名，如 `.uk`；未知为空。
    pub tld: String,
    /// GeoNames 语言列表（逗号分隔，首个为主要语言）。
    pub languages: String,
}

/// 一级行政区记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Admin1Record {
    /// 所属国家在 `countries` 中的下标。
    pub country: u16,
    /// GeoNames 行政区编码，如 `US.TX`。
    pub code: NameRef,
    /// 英文名。
    pub name_en: NameRef,
    /// 中文名（缺失时回退英文名）。
    pub name_zh: NameRef,
}

/// 城市记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CityRecord {
    /// GeoNames 编号。
    pub id: i64,
    /// 所属国家在 `countries` 中的下标。
    pub country: u16,
    /// 所属一级行政区下标。
    pub admin1: Option<u32>,
    /// 英文名。
    pub name_en: NameRef,
    /// 中文名（缺失时回退英文名）。
    pub name_zh: NameRef,
    /// 纬度。
    pub lat: f32,
    /// 经度。
    pub lon: f32,
    /// 人口。
    pub population: u32,
    /// 是否首都。
    pub capital: bool,
}

/// 一条别名文本及其条目区间。
#[derive(Debug, Clone)]
pub struct AliasText {
    /// 在 `alias_blob` 中的字节偏移。
    pub off: u32,
    /// 字节长度。
    pub len: u16,
    /// 前 3 字节分桶键。
    pub key: u32,
    /// [`TEXT_CJK`] / [`TEXT_RISKY`] 位标记。
    pub flags: u8,
    /// 条目区间起点。
    pub entry_start: u32,
    /// 条目区间终点（不含）。
    pub entry_end: u32,
}

impl Serialize for AliasText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut low = u64::from(self.off);
        low |= u64::from(self.len) << 24;
        low |= u64::from(self.key) << 33;
        low |= u64::from(self.flags) << 57;
        let high = u64::from(self.entry_start) | (u64::from(self.entry_end) << 32);
        (low, high).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AliasText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (low, high): (u64, u64) = Deserialize::deserialize(deserializer)?;
        Ok(Self {
            off: (low & 0x00FF_FFFF) as u32,
            len: ((low >> 24) & 0x1FF) as u16,
            key: ((low >> 33) & 0x00FF_FFFF) as u32,
            flags: ((low >> 57) & 0x3) as u8,
            entry_start: high as u32,
            entry_end: (high >> 32) as u32,
        })
    }
}

/// 一个别名指向的地点。
#[derive(Debug, Clone)]
pub struct AliasEntry {
    /// [`ALIAS_CANONICAL_EN`] / [`ALIAS_CANONICAL_ZH`] / [`ALIAS_ALTERNATE`]。
    pub kind: u8,
    /// 别名语言：0 英文、1 中文。
    pub lang: u8,
    /// 目标地点。
    pub target: AliasTarget,
}

impl Serialize for AliasEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (tag, index) = match self.target {
            AliasTarget::Country(index) => (0_u32, u32::from(index)),
            AliasTarget::Admin1(index) => (1, index),
            AliasTarget::City(index) => (2, index),
        };
        let packed =
            index | (tag << 24) | (u32::from(self.kind) << 26) | (u32::from(self.lang) << 28);
        packed.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AliasEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let packed: u32 = Deserialize::deserialize(deserializer)?;
        let index = packed & 0x00FF_FFFF;
        let tag = (packed >> 24) & 0x3;
        let kind = ((packed >> 26) & 0x3) as u8;
        let lang = ((packed >> 28) & 0x1) as u8;
        let target = match tag {
            0 => AliasTarget::Country(
                u16::try_from(index).map_err(|_| D::Error::custom("国家下标溢出"))?,
            ),
            1 => AliasTarget::Admin1(index),
            2 => AliasTarget::City(index),
            _ => return Err(D::Error::custom("未知别名目标类型")),
        };
        if kind > ALIAS_ALTERNATE || lang > LANG_ZH {
            return Err(D::Error::custom("非法别名类型或语言"));
        }
        Ok(Self { kind, lang, target })
    }
}

/// 别名目标，使用下标保持紧凑。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AliasTarget {
    /// 国家在 `countries` 中的下标。
    Country(u16),
    /// 一级行政区在 `admin1` 中的下标。
    Admin1(u32),
    /// 城市在 `cities` 中的下标。
    City(u32),
}

/// 别名语言。
pub const LANG_EN: u8 = 0;
/// 中文别名。
pub const LANG_ZH: u8 = 1;

impl Gazetteer {
    /// 只做 postcard 解码，不校验；调用方必须随后校验。
    pub fn decode(bytes: &[u8]) -> GeoResult<Self> {
        if bytes.is_empty() {
            return Err(GeoError::Asset(
                "地名库资产为空，请先运行 geo-prep 生成 assets/gazetteer.v1.bin".to_owned(),
            ));
        }
        Ok(postcard::from_bytes(bytes)?)
    }

    /// 编码为 postcard 字节。
    pub fn encode(&self) -> GeoResult<Vec<u8>> {
        Ok(postcard::to_allocvec(self)?)
    }

    /// 从 postcard 字节加载并校验。
    pub fn load(bytes: &[u8]) -> GeoResult<Self> {
        let gazetteer = Self::decode(bytes)?;
        gazetteer.validate()?;
        Ok(gazetteer)
    }

    /// 加载编译期嵌入的资产。
    pub fn load_embedded() -> GeoResult<Self> {
        Self::load(crate::GAZETTEER_BIN)
    }

    /// 取国家/行政区/城市名称。
    pub fn name(&self, reference: NameRef) -> &str {
        let start = reference.off as usize;
        let end = start + reference.len as usize;
        self.name_blob.get(start..end).unwrap_or("")
    }

    /// 取别名文本。
    pub fn alias_text(&self, index: usize) -> &str {
        let text = &self.alias_texts[index];
        &self.alias_blob[text.off as usize..text.off as usize + text.len as usize]
    }

    /// 取某条别名的全部目标。
    pub fn alias_entries(&self, index: usize) -> &[AliasEntry] {
        let text = &self.alias_texts[index];
        &self.alias_entries[text.entry_start as usize..text.entry_end as usize]
    }

    /// 国家级地点坐标。
    pub fn country_coords(&self, index: usize) -> (f32, f32) {
        let country = &self.countries[index];
        (country.lat, country.lon)
    }

    /// 严格校验资产内部一致性；任何问题都硬失败。
    pub fn validate(&self) -> GeoResult<()> {
        if self.schema != GAZETTEER_SCHEMA {
            return Err(GeoError::Asset(format!(
                "地名库 schema {} 不受支持（期望 {GAZETTEER_SCHEMA}）",
                self.schema
            )));
        }
        if self.countries.is_empty() || self.cities.is_empty() {
            return Err(GeoError::Asset("地名库缺少国家或城市记录".to_owned()));
        }
        if self.name_blob.len() > u32::MAX as usize {
            return Err(GeoError::Asset("名称 blob 过大".to_owned()));
        }
        let name = |reference: NameRef| self.name(reference);

        for (index, country) in self.countries.iter().enumerate() {
            if country.code.len() != 2 || !country.code.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(GeoError::Asset(format!("国家 {index} 的 ISO2 非法")));
            }
            if name(country.name_en).is_empty() || name(country.name_zh).is_empty() {
                return Err(GeoError::Asset(format!("国家 {index} 缺少名称")));
            }
            if !country.lat.is_finite() || !country.lon.is_finite() {
                return Err(GeoError::Asset(format!("国家 {index} 坐标非有限")));
            }
            if let Some(capital) = country.capital
                && capital as usize >= self.cities.len()
            {
                return Err(GeoError::Asset(format!("国家 {index} 首都下标越界")));
            }
        }

        for (index, admin) in self.admin1.iter().enumerate() {
            if admin.country as usize >= self.countries.len() {
                return Err(GeoError::Asset(format!("行政区 {index} 国家下标越界")));
            }
            if name(admin.code).is_empty()
                || name(admin.name_en).is_empty()
                || name(admin.name_zh).is_empty()
            {
                return Err(GeoError::Asset(format!("行政区 {index} 缺少名称")));
            }
        }

        for (index, city) in self.cities.iter().enumerate() {
            if city.id <= 0 {
                return Err(GeoError::Asset(format!(
                    "城市 {index} 的 GeoNames 编号非法"
                )));
            }
            if city.country as usize >= self.countries.len() {
                return Err(GeoError::Asset(format!("城市 {index} 国家下标越界")));
            }
            if name(city.name_en).is_empty() || name(city.name_zh).is_empty() {
                return Err(GeoError::Asset(format!("城市 {index} 缺少名称")));
            }
            if !city.lat.is_finite() || !city.lon.is_finite() {
                return Err(GeoError::Asset(format!("城市 {index} 坐标非有限")));
            }
            if let Some(admin) = city.admin1
                && admin as usize >= self.admin1.len()
            {
                return Err(GeoError::Asset(format!("城市 {index} 行政区下标越界")));
            }
        }

        if self.alias_blob.len() > u32::MAX as usize {
            return Err(GeoError::Asset("别名 blob 过大".to_owned()));
        }

        let mut previous: Option<(u32, u16, &str)> = None;
        for (index, text) in self.alias_texts.iter().enumerate() {
            let start = text.off as usize;
            let end = start + text.len as usize;
            if start > end || end > self.alias_blob.len() {
                return Err(GeoError::Asset(format!("别名 {index} 文本区间越界")));
            }
            let value = &self.alias_blob[start..end];
            if value.is_empty() {
                return Err(GeoError::Asset(format!("别名 {index} 为空")));
            }
            if fold::bucket_key(value) != text.key {
                return Err(GeoError::Asset(format!("别名 {index} 分桶键不一致")));
            }
            if let Some((key, len, previous_text)) = previous {
                let order = key
                    .cmp(&text.key)
                    .then_with(|| text.len.cmp(&len))
                    .then_with(|| previous_text.cmp(value));
                if order == std::cmp::Ordering::Greater {
                    return Err(GeoError::Asset("别名表未按规范排序".to_owned()));
                }
            }
            previous = Some((text.key, text.len, value));

            if text.entry_start > text.entry_end
                || text.entry_end as usize > self.alias_entries.len()
            {
                return Err(GeoError::Asset(format!("别名 {index} 条目区间越界")));
            }
            if text.entry_start == text.entry_end {
                return Err(GeoError::Asset(format!("别名 {index} 没有目标")));
            }
        }

        for (index, entry) in self.alias_entries.iter().enumerate() {
            match entry.target {
                AliasTarget::Country(target) if target as usize >= self.countries.len() => {
                    return Err(GeoError::Asset(format!("别名条目 {index} 国家下标越界")));
                }
                AliasTarget::Admin1(target) if target as usize >= self.admin1.len() => {
                    return Err(GeoError::Asset(format!("别名条目 {index} 行政区下标越界")));
                }
                AliasTarget::City(target) if target as usize >= self.cities.len() => {
                    return Err(GeoError::Asset(format!("别名条目 {index} 城市下标越界")));
                }
                _ => {}
            }
        }

        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// 供各模块单测使用的最小地名库：GB/US 两个国家、三座城市、一个行政区。
    pub(crate) fn tiny_gazetteer() -> Gazetteer {
        let blob = "londonnew yorktexasyork".to_owned();
        let mut names = NameBlob::default();
        let gb_en = names.add("United Kingdom");
        let gb_zh = names.add("英国");
        let us_en = names.add("United States");
        let us_zh = names.add("美国");
        let tx_code = names.add("US.TX");
        let tx_en = names.add("Texas");
        let tx_zh = names.add("得克萨斯州");
        let york_en = names.add("York");
        let york_zh = names.add("约克");
        let london_en = names.add("London");
        let london_zh = names.add("伦敦");
        let ny_en = names.add("New York");
        let ny_zh = names.add("纽约");
        Gazetteer {
            schema: GAZETTEER_SCHEMA,
            source: "test".to_owned(),
            countries: vec![
                CountryRecord {
                    code: "GB".to_owned(),
                    name_en: gb_en,
                    name_zh: gb_zh,
                    capital: Some(1),
                    population: 67_000_000,
                    lat: 54.0,
                    lon: -2.0,
                    tld: ".uk".to_owned(),
                    languages: "en-GB".to_owned(),
                },
                CountryRecord {
                    code: "US".to_owned(),
                    name_en: us_en,
                    name_zh: us_zh,
                    capital: None,
                    population: 330_000_000,
                    lat: 39.0,
                    lon: -98.0,
                    tld: ".us".to_owned(),
                    languages: "en-US".to_owned(),
                },
            ],
            admin1: vec![Admin1Record {
                country: 1,
                code: tx_code,
                name_en: tx_en,
                name_zh: tx_zh,
            }],
            cities: vec![
                CityRecord {
                    id: 2_633_352,
                    country: 0,
                    admin1: None,
                    name_en: york_en,
                    name_zh: york_zh,
                    lat: 53.959,
                    lon: -1.081,
                    population: 156_000,
                    capital: false,
                },
                CityRecord {
                    id: 2_643_743,
                    country: 0,
                    admin1: None,
                    name_en: london_en,
                    name_zh: london_zh,
                    lat: 51.5074,
                    lon: -0.1278,
                    population: 8_900_000,
                    capital: true,
                },
                CityRecord {
                    id: 5_128_581,
                    country: 1,
                    admin1: None,
                    name_en: ny_en,
                    name_zh: ny_zh,
                    lat: 40.7128,
                    lon: -74.006,
                    population: 8_300_000,
                    capital: false,
                },
            ],
            name_blob: names.into_string(),
            alias_blob: blob,
            alias_texts: vec![
                AliasText {
                    off: 0,
                    len: 6,
                    key: fold::bucket_key("london"),
                    flags: 0,
                    entry_start: 0,
                    entry_end: 1,
                },
                AliasText {
                    off: 6,
                    len: 8,
                    key: fold::bucket_key("new york"),
                    flags: 0,
                    entry_start: 1,
                    entry_end: 2,
                },
                AliasText {
                    off: 14,
                    len: 5,
                    key: fold::bucket_key("texas"),
                    flags: 0,
                    entry_start: 2,
                    entry_end: 3,
                },
                AliasText {
                    off: 19,
                    len: 4,
                    key: fold::bucket_key("york"),
                    flags: 0,
                    entry_start: 3,
                    entry_end: 4,
                },
            ],
            alias_entries: vec![
                AliasEntry {
                    kind: ALIAS_CANONICAL_EN,
                    lang: LANG_EN,
                    target: AliasTarget::City(1),
                },
                AliasEntry {
                    kind: ALIAS_CANONICAL_EN,
                    lang: LANG_EN,
                    target: AliasTarget::City(2),
                },
                AliasEntry {
                    kind: ALIAS_CANONICAL_EN,
                    lang: LANG_EN,
                    target: AliasTarget::Admin1(0),
                },
                AliasEntry {
                    kind: ALIAS_CANONICAL_EN,
                    lang: LANG_EN,
                    target: AliasTarget::City(0),
                },
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Gazetteer {
        let mut names = NameBlob::default();
        let fr_en = names.add("France");
        let fr_zh = names.add("法国");
        let paris_en = names.add("Paris");
        let paris_zh = names.add("巴黎");
        Gazetteer {
            schema: GAZETTEER_SCHEMA,
            source: "test".to_owned(),
            countries: vec![CountryRecord {
                code: "FR".to_owned(),
                name_en: fr_en,
                name_zh: fr_zh,
                capital: Some(0),
                population: 67_000_000,
                lat: 46.0,
                lon: 2.0,
                tld: ".fr".to_owned(),
                languages: "fr-FR".to_owned(),
            }],
            admin1: Vec::new(),
            cities: vec![CityRecord {
                id: 2988507,
                country: 0,
                admin1: None,
                name_en: paris_en,
                name_zh: paris_zh,
                lat: 48.8566,
                lon: 2.3522,
                population: 2_100_000,
                capital: true,
            }],
            name_blob: names.into_string(),
            alias_blob: "paris巴黎".to_owned(),
            alias_texts: vec![
                AliasText {
                    off: 0,
                    len: 5,
                    key: fold::bucket_key("paris"),
                    flags: 0,
                    entry_start: 0,
                    entry_end: 1,
                },
                AliasText {
                    off: 5,
                    len: 6,
                    key: fold::bucket_key("巴黎"),
                    flags: TEXT_CJK,
                    entry_start: 1,
                    entry_end: 2,
                },
            ],
            alias_entries: vec![
                AliasEntry {
                    kind: ALIAS_CANONICAL_EN,
                    lang: LANG_EN,
                    target: AliasTarget::City(0),
                },
                AliasEntry {
                    kind: ALIAS_CANONICAL_ZH,
                    lang: LANG_ZH,
                    target: AliasTarget::City(0),
                },
            ],
        }
    }

    #[test]
    fn roundtrip_and_validate() {
        let gazetteer = sample();
        gazetteer.validate().expect("合法");
        let bytes = postcard::to_allocvec(&gazetteer).expect("编码");
        let back = Gazetteer::load(&bytes).expect("解码");
        assert_eq!(back.name(back.cities[0].name_en), "Paris");
        assert_eq!(back.alias_text(1), "巴黎");
    }

    #[test]
    fn rejects_unsorted_aliases() {
        let mut gazetteer = sample();
        gazetteer.alias_texts.swap(0, 1);
        assert!(gazetteer.validate().is_err());
    }

    #[test]
    fn rejects_dangling_target() {
        let mut gazetteer = sample();
        gazetteer.alias_entries[0].target = AliasTarget::City(9);
        assert!(gazetteer.validate().is_err());
    }
}
