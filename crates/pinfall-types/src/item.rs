//! 采集与锚定的中间数据结构：原始条目 → 规范化文档 → 锚定文档。

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ids::{CountryCode, DocId, PlaceId, PublisherId, SourceId};
use crate::lang::Lang;

/// 发布时间质量：明确告知该时间是可精确到点的发布时刻，还是只有日期或批次。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeQuality {
    /// 来源明确给出精确到秒的发布时间。
    PreciselyPublished,
    /// 来源只给出日期，时刻部分不可信。
    DayOnly,
    /// 只有批次时间（例如 GDELT 的 15 分钟批次），不是文章发布时间。
    #[default]
    BatchOnly,
}

/// 采集源返回的原始条目，未经规范化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawItem {
    /// 来源标识（采集通道，不是发布者域名）。
    pub source: SourceId,
    /// 发布者域名；缺省时由规范化阶段回退到 URL host。
    #[serde(default)]
    pub publisher: Option<PublisherId>,
    /// 原始 URL，可能带跟踪参数。
    pub url: String,
    /// 原始标题。
    pub title: String,
    /// 原始摘要，可能含 HTML。
    pub summary: Option<String>,
    /// 来源给出的发布时间（可能缺失）。
    pub published_at: Option<DateTime<Utc>>,
    /// 发布时间的来源质量。
    #[serde(default)]
    pub time_quality: TimeQuality,
    /// 来源侧语言提示。
    pub lang_hint: Option<Lang>,
    /// 抓取时刻。
    pub fetched_at: DateTime<Utc>,
    /// 来源自带的地理线索（如 GDELT V2Locations）。
    #[serde(default)]
    pub geo_hints: Vec<GeoHint>,
}

/// 来源自带的地理线索，仅作锚定参考，不作为最终结论。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoHint {
    /// 地名原文。
    pub name: String,
    /// 纬度，-90..=90。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lat: f32,
    /// 经度，-180..=180。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lon: f32,
    /// 地名要素类型（如 `city`、`country`）。
    pub feature: Option<String>,
    /// 来源给出的国家码（ISO 3166-1 alpha-2）；GDELT 的 FIPS 10-4 由采集层映射，
    /// 认不出的码保留 `None`，不猜测。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<CountryCode>,
}

/// 规范化后的文档：URL、标题、时间与语言都已确定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalizedDocument {
    /// 稳定标识，等于 `SHA256(canonical_url)` 前 16 字节。
    pub id: DocId,
    /// 来源标识（采集通道）。
    pub source: SourceId,
    /// 发布者域名；规范化阶段保证新文档非空，旧库 legacy 行可能缺失。
    #[serde(default)]
    pub publisher: Option<PublisherId>,
    /// 规范化后的 URL。
    pub canonical_url: String,
    /// 规范化后的标题。
    pub title: String,
    /// 规范化后的摘要。
    pub summary: Option<String>,
    /// 发布时间，缺失即为 `None`，禁止用抓取时间冒充。
    pub published_at: Option<DateTime<Utc>>,
    /// 发布时间的来源质量。
    #[serde(default)]
    pub time_quality: TimeQuality,
    /// 抓取时刻。
    pub fetched_at: DateTime<Utc>,
    /// 判定后的语言。
    pub lang: Lang,
    /// 来源自带地理线索。
    #[serde(default)]
    pub geo_hints: Vec<GeoHint>,
}

impl NormalizedDocument {
    /// 发布者；新文档直接给出，legacy 文档才回退到 URL host。
    pub fn publisher_id(&self) -> Option<PublisherId> {
        self.publisher
            .clone()
            .or_else(|| PublisherId::from_url_str(&self.canonical_url))
    }
}

/// 标题指纹：小写化后的标题取 `SHA256` 前 16 字节。
pub fn title_fingerprint(title: &str) -> [u8; 16] {
    let digest = Sha256::digest(title.to_lowercase().as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

/// 增量去重器：URL 全局唯一，标题指纹只在同一发布者内部去重。
///
/// 跨发布者保留同题通稿，避免抹掉独立来源扩散信号；同一发布者通过多个采集通道
/// 重复供稿时仍然合并。每次规范化批次使用新实例。
#[derive(Debug, Default)]
pub struct Deduper {
    urls: HashSet<DocId>,
    titles: HashSet<(PublisherId, [u8; 16])>,
}

impl Deduper {
    /// 空去重器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 判断该文档是否应当保留；返回 `false` 表示命中 URL 或同发布者标题重复。
    pub fn accept(&mut self, doc: &NormalizedDocument) -> bool {
        if !self.urls.insert(doc.id) {
            return false;
        }
        let Some(publisher) = doc.publisher_id() else {
            // 无法确定发布者时只保留 URL 全局去重，不猜测跨文档合并。
            return true;
        };
        self.titles
            .insert((publisher, title_fingerprint(&doc.title)))
    }

    /// 已经接受的文档数。
    pub fn accepted(&self) -> usize {
        self.urls.len()
    }
}

/// 地点锚定方法，决定基础置信度并参与解释。
///
/// `GeoHint*` 系列把「来源地理线索」拆成可解释的等级，避免再用一个笼统的
/// `geo_hint` 同时表示「名称精确命中」与「50 公里外的最近城市」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorMethod {
    /// 线索名称精确命中且来源国家码一致。
    GeoHintExact,
    /// 线索坐标落在城市 15 公里内且国家一致。
    GeoHintNear,
    /// 线索坐标落在城市 15 公里到线索半径之间（近似城市）。
    GeoHintApprox,
    /// 只能确定到国家（国家码、国家/行政区名称，或坐标离城市过远）。
    GeoHintCountry,
    /// 名称命中的城市与来源国家码冲突，且正文提供了该城市所属国家/省份上下文。
    GeoHintConflict,
    /// 精确别名命中（含多语别名）。
    ExactAlias,
    /// 官方译名命中。
    OfficialTranslation,
    /// 部分匹配，需要上下文加权。
    PartialMatch,
    /// 低置信度上卷到国家。
    CountryRollup,
}

impl AnchorMethod {
    /// 方法基础置信度；消歧阶段在此基础上继续加权。
    pub const fn base_confidence(self) -> f32 {
        match self {
            Self::GeoHintExact => 0.95,
            Self::GeoHintNear => 0.90,
            Self::GeoHintApprox => 0.75,
            Self::GeoHintCountry => 0.90,
            Self::GeoHintConflict => 0.55,
            Self::ExactAlias => 0.90,
            Self::OfficialTranslation => 0.85,
            Self::PartialMatch => 0.60,
            Self::CountryRollup => 0.40,
        }
    }
}

/// 单次地点提及：文档与地点的关联及其可信度。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceMention {
    /// 地点标识。
    pub place: PlaceId,
    /// 英文名。
    pub name_en: String,
    /// 中文名。
    pub name_zh: String,
    /// 纬度。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lat: f32,
    /// 经度。
    #[serde(with = "crate::serde_f32_4dp")]
    pub lon: f32,
    /// 最终置信度，0..=1。
    #[serde(with = "crate::serde_f32_4dp")]
    pub confidence: f32,
    /// 命中方法。
    pub method: AnchorMethod,
    /// 是否为低置信度上卷到国家后的结果。
    pub rolled_up: bool,
    /// 名称命中的城市与来源国家码冲突（此时城市只在正文有上下文时以低置信保留）。
    #[serde(default)]
    pub country_conflict: bool,
}

/// 已完成地点锚定的文档。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnchoredDocument {
    /// 规范化文档。
    pub doc: NormalizedDocument,
    /// 地点提及，按置信度降序、地点稳定序排列。
    #[serde(default)]
    pub places: Vec<PlaceMention>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_method_confidence_is_ordered() {
        assert_eq!(AnchorMethod::GeoHintExact.base_confidence(), 0.95);
        assert_eq!(AnchorMethod::GeoHintNear.base_confidence(), 0.90);
        assert_eq!(AnchorMethod::GeoHintApprox.base_confidence(), 0.75);
        assert_eq!(AnchorMethod::GeoHintCountry.base_confidence(), 0.90);
        assert_eq!(AnchorMethod::GeoHintConflict.base_confidence(), 0.55);
        assert!(
            AnchorMethod::GeoHintExact.base_confidence()
                > AnchorMethod::GeoHintNear.base_confidence()
        );
        assert!(
            AnchorMethod::GeoHintNear.base_confidence()
                > AnchorMethod::GeoHintApprox.base_confidence()
        );
        assert!(
            AnchorMethod::GeoHintApprox.base_confidence()
                > AnchorMethod::GeoHintConflict.base_confidence()
        );
        assert!(
            AnchorMethod::ExactAlias.base_confidence()
                > AnchorMethod::OfficialTranslation.base_confidence()
        );
        assert!(
            AnchorMethod::OfficialTranslation.base_confidence()
                > AnchorMethod::PartialMatch.base_confidence()
        );
        assert!(
            AnchorMethod::PartialMatch.base_confidence()
                > AnchorMethod::CountryRollup.base_confidence()
        );
    }

    #[test]
    fn geo_hint_country_is_optional_and_serialized_when_present() {
        let hint = GeoHint {
            name: "Tokyo".to_owned(),
            lat: 35.6895,
            lon: 139.6917,
            feature: Some("city".to_owned()),
            country: Some(CountryCode::new("JP").expect("合法")),
        };
        let json = serde_json::to_string(&hint).expect("序列化");
        assert!(json.contains("\"country\":\"JP\""), "{json}");
        let back: GeoHint = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back, hint);

        let legacy: GeoHint =
            serde_json::from_str(r#"{"name":"Tokyo","lat":35.6895,"lon":139.6917,"feature":null}"#)
                .expect("缺省国家码仍可解析");
        assert_eq!(legacy.country, None);
    }

    #[test]
    fn place_mention_serializes_floats_with_four_decimals() {
        let mention = PlaceMention {
            place: PlaceId::Country(crate::ids::CountryCode::new("JP").expect("合法")),
            name_en: "Japan".to_owned(),
            name_zh: "日本".to_owned(),
            lat: 35.6895,
            lon: 139.6917,
            confidence: 0.9,
            method: AnchorMethod::ExactAlias,
            rolled_up: false,
            country_conflict: false,
        };
        let json = serde_json::to_string(&mention).expect("序列化");
        assert!(json.contains("\"lat\":35.6895"), "{json}");
        assert!(json.contains("\"confidence\":0.9"), "{json}");
    }
}
