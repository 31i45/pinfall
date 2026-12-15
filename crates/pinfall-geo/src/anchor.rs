//! 地点锚定、打分与消歧。
//!
//! 流程：折叠文本 → 最长别名命中 → 上下文信号（国家/行政区/媒体所在国/邻近地名）
//! → 同名分组消歧 → 置信度加权 → 低置信度上卷 → 稳定排序。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_types::{
    AnchorMethod as Method, CityId, CountryCode, HeatConfig, Lang, NormalizedDocument,
    PlaceAnchorer, PlaceId, PlaceMention, round4,
};

use crate::error::{GeoError, GeoResult};
use crate::fold::{fold, fold_with_case};
use crate::matcher::{AliasIndex, Hit};
use crate::model::{
    ALIAS_CANONICAL_EN, ALIAS_CANONICAL_ZH, Gazetteer, LANG_EN, LANG_ZH, TEXT_RISKY,
};

/// 国家/行政区代码记号没有对应的别名文本，用哨兵值表示“来自任意文本”。
const TOKEN_TEXT: u32 = u32::MAX;

/// 线索坐标落在城市 15 公里内视为“命中该城市”。
pub const HINT_EXACT_RADIUS_KM: f64 = 15.0;

/// 通用 ccTLD：只作弱信号，不提供媒体国加成（`ai`/`io`/`tv`/`fm`/`me`/`co`/`cc`）。
const GENERIC_TLDS: &[&str] = &[".ai", ".io", ".tv", ".fm", ".me", ".co", ".cc"];

/// 人工审核的国家码白名单；普通词语或高风险缩写（如 AI/IN/IT/TV）不得进入。
const SAFE_COUNTRY_CODE_TOKENS: &[&str] = &[
    "AE", "AR", "AU", "BR", "CA", "CN", "DE", "EG", "ES", "FR", "GB", "ID", "IE", "JP", "KP", "KR",
    "MX", "NG", "NL", "NZ", "PK", "PL", "PT", "RU", "SA", "SE", "SG", "TH", "TR", "TW", "UA", "US",
    "VN", "ZA",
];

/// 基于地名库的锚定器。
pub struct GazetteerAnchorer {
    gazetteer: Gazetteer,
    index: AliasIndex,
    country_by_code: BTreeMap<String, u16>,
    city_country: Vec<u16>,
    tlds: Vec<(String, u16)>,
    admin1_short: BTreeMap<String, Vec<u32>>,
    hint_radius_km: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlaceRef {
    Country(u16),
    City(u32),
}

#[derive(Debug, Clone, Copy)]
struct MentionDraft {
    place: PlaceRef,
    confidence: f32,
    method: Method,
    rolled_up: bool,
    country_conflict: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MediaSignal {
    country: u16,
    /// 通用 ccTLD 只是弱信号：不参与上下文加分，也不加置信度。
    strong: bool,
}

#[derive(Debug, Clone)]
struct Signals {
    /// 国家 → 产生该信号的别名文本下标集合。
    countries: BTreeMap<u16, BTreeSet<u32>>,
    /// 行政区 → 产生该信号的别名文本下标集合。
    admin1: BTreeMap<u32, BTreeSet<u32>>,
    media: Option<MediaSignal>,
}

impl Signals {
    fn has_region_context(&self) -> bool {
        !self.countries.is_empty() || !self.admin1.is_empty()
    }

    /// 正文是否同时给出了该城市所属国家或省份的上下文。
    fn supports_city(&self, country: u16, admin1: Option<u32>) -> bool {
        self.countries.contains_key(&country)
            || admin1.is_some_and(|admin| self.admin1.contains_key(&admin))
    }
}

impl GazetteerAnchorer {
    /// 用内存地名库构建锚定器。
    pub fn new(gazetteer: Gazetteer) -> GeoResult<Self> {
        gazetteer.validate()?;

        let mut country_by_code = BTreeMap::new();
        for (index, country) in gazetteer.countries.iter().enumerate() {
            country_by_code.insert(country.code.clone(), index as u16);
        }

        let city_country = gazetteer.cities.iter().map(|city| city.country).collect();

        let mut tlds: Vec<(String, u16)> = gazetteer
            .countries
            .iter()
            .enumerate()
            .filter_map(|(index, country)| {
                let tld = country.tld.trim().to_ascii_lowercase();
                if tld.starts_with('.') && tld.len() > 1 {
                    Some((tld, index as u16))
                } else {
                    None
                }
            })
            .collect();
        tlds.sort_by(|left, right| {
            right
                .0
                .len()
                .cmp(&left.0.len())
                .then_with(|| left.0.cmp(&right.0))
        });

        let mut admin1_short: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for (index, admin) in gazetteer.admin1.iter().enumerate() {
            if let Some((_, short)) = gazetteer.name(admin.code).rsplit_once('.')
                && short.len() >= 2
            {
                admin1_short
                    .entry(short.to_ascii_uppercase())
                    .or_default()
                    .push(index as u32);
            }
        }

        let index = AliasIndex::build(&gazetteer);
        let hint_radius_km = HeatConfig::load_embedded()
            .map_err(|error| GeoError::Asset(format!("内嵌热度配置非法：{error}")))?
            .hint_radius_km;
        Ok(Self {
            gazetteer,
            index,
            country_by_code,
            city_country,
            tlds,
            admin1_short,
            hint_radius_km,
        })
    }

    /// 覆盖地理线索的最大半径（公里）；默认取内嵌配置的 `hint_radius_km`。
    pub fn with_hint_radius_km(mut self, radius_km: f32) -> Self {
        if radius_km.is_finite() && radius_km > 0.0 {
            self.hint_radius_km = radius_km;
        }
        self
    }

    /// 当前生效的地理线索半径。
    pub fn hint_radius_km(&self) -> f32 {
        self.hint_radius_km
    }

    /// 从 postcard 字节构建。
    pub fn from_bytes(bytes: &[u8]) -> GeoResult<Self> {
        Self::new(Gazetteer::decode(bytes)?)
    }

    /// 加载编译期嵌入的地名库。
    pub fn load_embedded() -> GeoResult<Self> {
        Self::new(Gazetteer::decode(crate::GAZETTEER_BIN)?)
    }

    /// 只读地名库。
    pub fn gazetteer(&self) -> &Gazetteer {
        &self.gazetteer
    }

    fn anchor_document(&self, doc: &NormalizedDocument) -> Vec<PlaceMention> {
        let mut raw = doc.title.clone();
        if let Some(summary) = doc.summary.as_deref()
            && !summary.is_empty()
        {
            raw.push('\n');
            raw.push_str(summary);
        }
        let (folded, folded_case) = fold_with_case(&raw);
        let doc_lang = if doc.lang == Lang::Unknown {
            Lang::from_dominant_script(&raw)
        } else {
            doc.lang
        };

        let main_hits = self.index.scan(&self.gazetteer, &folded, false);
        let mut signals = Signals {
            countries: BTreeMap::new(),
            admin1: BTreeMap::new(),
            media: self.media_signal(&doc.canonical_url),
        };
        let mut country_hits: BTreeMap<u16, (f32, Method)> = BTreeMap::new();

        self.collect_context(&folded, &raw, &main_hits, &mut signals, &mut country_hits);

        let mut city_hits: Vec<CityHit> = Vec::new();
        for hit in main_hits {
            let text = &self.gazetteer.alias_texts[hit.text as usize];
            let alias = self.gazetteer.alias_text(hit.text as usize);
            let single_latin = text.flags & crate::model::TEXT_CJK == 0 && !alias.contains(' ');
            if single_latin && !folded_case.get(hit.start).copied().unwrap_or(false) {
                continue;
            }
            let risky = text.flags & TEXT_RISKY != 0;
            if risky && !signals.has_region_context() {
                continue;
            }
            let entries = self.gazetteer.alias_entries(hit.text as usize);
            let country_targets: BTreeSet<u16> = entries
                .iter()
                .filter_map(|entry| match entry.target {
                    crate::model::AliasTarget::Country(country) => Some(country),
                    _ => None,
                })
                .collect();
            for entry in entries {
                match entry.target {
                    crate::model::AliasTarget::City(city) => {
                        if !country_targets.is_empty()
                            && !country_targets.contains(&self.city_country[city as usize])
                        {
                            continue;
                        }
                        let method = method_for(entry.kind, entry.lang, doc_lang);
                        city_hits.push(CityHit {
                            text: hit.text,
                            city,
                            method,
                        });
                    }
                    crate::model::AliasTarget::Country(country) => {
                        let method = method_for(entry.kind, entry.lang, doc_lang);
                        let confidence = method.base_confidence();
                        country_hits
                            .entry(country)
                            .and_modify(|slot| {
                                if confidence > slot.0 {
                                    *slot = (confidence, method);
                                }
                            })
                            .or_insert((confidence, method));
                    }
                    crate::model::AliasTarget::Admin1(_) => {}
                }
            }
        }

        let mut drafts: Vec<MentionDraft> = Vec::new();
        for (country, (confidence, method)) in country_hits {
            drafts.push(MentionDraft {
                place: PlaceRef::Country(country),
                confidence,
                method,
                rolled_up: false,
                country_conflict: false,
            });
        }

        let mut city_groups: BTreeMap<u32, Vec<CityHit>> = BTreeMap::new();
        for hit in city_hits {
            city_groups.entry(hit.text).or_default().push(hit);
        }

        let mut outcomes: Vec<(u32, Resolution)> = Vec::new();
        for group in city_groups.into_values() {
            let resolution = self.resolve_group(&group, &signals, doc_lang);
            outcomes.push((group[0].text, resolution));
        }

        // 如果同一别名既是行政区又名为城市，且该行政区被文中另一座城市用作归属，
        // 则优先把这次命中当作行政区上下文，不额外生成同名城市/国家上卷。
        let admin1_used: BTreeSet<u32> = outcomes
            .iter()
            .filter_map(|(_, resolution)| match resolution {
                Resolution::City { city, .. } => self.gazetteer.cities[*city as usize].admin1,
                Resolution::Country(_) => None,
            })
            .collect();

        let mut resolved_cities: Vec<(u32, Method)> = Vec::new();
        let mut ambiguous_cities: Vec<u32> = Vec::new();
        let mut rollup_countries: BTreeSet<u16> = BTreeSet::new();
        for (text, resolution) in outcomes {
            let entries = self.gazetteer.alias_entries(text as usize);
            match resolution {
                Resolution::City {
                    city,
                    method,
                    ambiguous,
                } => {
                    let city_admin1 = self.gazetteer.cities[city as usize].admin1;
                    let region_qualifier = entries.iter().any(|entry| match entry.target {
                        crate::model::AliasTarget::Admin1(admin1) => {
                            admin1_used.contains(&admin1) && city_admin1 != Some(admin1)
                        }
                        _ => false,
                    });
                    if region_qualifier {
                        continue;
                    }
                    if ambiguous {
                        // 人口回退/歧义消解不得冒充精确城市：以 0.40 进入上卷通道。
                        ambiguous_cities.push(city);
                    } else {
                        resolved_cities.push((city, method));
                    }
                }
                Resolution::Country(country) => {
                    let region_qualifier = entries.iter().any(|entry| match entry.target {
                        crate::model::AliasTarget::Admin1(admin1) => admin1_used.contains(&admin1),
                        _ => false,
                    });
                    if !region_qualifier {
                        rollup_countries.insert(country);
                    }
                }
            }
        }

        let resolved_set: BTreeSet<u32> = resolved_cities.iter().map(|(city, _)| *city).collect();
        let neighbor_counts = self.neighbor_counts(&resolved_set);
        for (city, method) in resolved_cities {
            let country = self.city_country[city as usize];
            let confidence = self.city_confidence(
                city,
                country,
                method.base_confidence(),
                &signals,
                &neighbor_counts,
            );
            drafts.push(MentionDraft {
                place: PlaceRef::City(city),
                confidence,
                method,
                rolled_up: false,
                country_conflict: false,
            });
        }

        for country in rollup_countries {
            drafts.push(MentionDraft {
                place: PlaceRef::Country(country),
                confidence: Method::CountryRollup.base_confidence(),
                method: Method::CountryRollup,
                rolled_up: true,
                country_conflict: false,
            });
        }

        for city in ambiguous_cities {
            drafts.push(MentionDraft {
                place: PlaceRef::City(city),
                confidence: Method::CountryRollup.base_confidence(),
                method: Method::CountryRollup,
                rolled_up: true,
                country_conflict: false,
            });
        }

        drafts.extend(self.hint_mentions(doc, &signals));

        // 低于 0.5 的城市一律上卷到国家，禁止伪造精确城市。
        let mut final_drafts: Vec<MentionDraft> = Vec::with_capacity(drafts.len());
        for draft in drafts {
            if let PlaceRef::City(city) = draft.place
                && draft.confidence < 0.5
            {
                let country = self.city_country[city as usize];
                if country != u16::MAX {
                    final_drafts.push(MentionDraft {
                        place: PlaceRef::Country(country),
                        confidence: Method::CountryRollup.base_confidence(),
                        method: Method::CountryRollup,
                        rolled_up: true,
                        country_conflict: false,
                    });
                }
                continue;
            }
            final_drafts.push(draft);
        }

        self.finish(final_drafts)
    }

    fn collect_context(
        &self,
        folded: &str,
        raw: &str,
        main_hits: &[Hit],
        signals: &mut Signals,
        country_hits: &mut BTreeMap<u16, (f32, Method)>,
    ) {
        for hit in self.index.scan(&self.gazetteer, folded, true) {
            // 别名若被更长的城市名完全包含（如 Kansas City 中的 Kansas），
            // 它只是城市名的一部分，不应额外提供行政区/国家上下文。
            let contained = main_hits.iter().any(|main| {
                main.start <= hit.start
                    && hit.end <= main.end
                    && (main.start != hit.start || main.end != hit.end)
            });
            if contained {
                continue;
            }
            for entry in self.gazetteer.alias_entries(hit.text as usize) {
                match entry.target {
                    crate::model::AliasTarget::Country(country) => {
                        signals
                            .countries
                            .entry(country)
                            .or_default()
                            .insert(hit.text);
                    }
                    crate::model::AliasTarget::Admin1(admin) => {
                        signals.admin1.entry(admin).or_default().insert(hit.text);
                    }
                    crate::model::AliasTarget::City(_) => {}
                }
            }
        }

        self.collect_code_tokens(raw, signals, country_hits);
    }

    fn collect_code_tokens(
        &self,
        raw: &str,
        signals: &mut Signals,
        country_hits: &mut BTreeMap<u16, (f32, Method)>,
    ) {
        let cleaned = raw.replace('.', "");
        for token in cleaned.split(|ch: char| !ch.is_alphanumeric()) {
            if token.len() < 2 || token.len() > 3 {
                continue;
            }
            if !token.bytes().all(|byte| byte.is_ascii_uppercase()) {
                continue;
            }
            let country = match token {
                "UK" => self.country_by_code.get("GB").copied(),
                "USA" => self.country_by_code.get("US").copied(),
                "UAE" => self.country_by_code.get("AE").copied(),
                _ if token.len() == 2 && SAFE_COUNTRY_CODE_TOKENS.contains(&token) => {
                    self.country_by_code.get(token).copied()
                }
                _ => None,
            };
            if let Some(country) = country {
                signals
                    .countries
                    .entry(country)
                    .or_default()
                    .insert(TOKEN_TEXT);
                let method = Method::PartialMatch;
                country_hits
                    .entry(country)
                    .and_modify(|slot| {
                        if method.base_confidence() > slot.0 {
                            *slot = (method.base_confidence(), method);
                        }
                    })
                    .or_insert((method.base_confidence(), method));
            }
            if token.len() == 2
                && let Some(admin1) = self.admin1_short.get(token)
            {
                for admin in admin1 {
                    signals.admin1.entry(*admin).or_default().insert(TOKEN_TEXT);
                }
            }
        }
    }

    fn neighbor_counts(&self, cities: &BTreeSet<u32>) -> BTreeMap<u16, u32> {
        let mut counts: BTreeMap<u16, u32> = BTreeMap::new();
        for city in cities {
            let country = self.city_country[*city as usize];
            *counts.entry(country).or_default() += 1;
        }
        counts
    }

    fn resolve_group(&self, group: &[CityHit], signals: &Signals, doc_lang: Lang) -> Resolution {
        let mut best: BTreeMap<u32, Method> = BTreeMap::new();
        for hit in group {
            best.entry(hit.city)
                .and_modify(|method| {
                    if hit.method.base_confidence() > method.base_confidence() {
                        *method = hit.method;
                    }
                })
                .or_insert(hit.method);
        }
        let cities: Vec<u32> = best.keys().copied().collect();
        if cities.len() == 1 {
            return city_resolution(cities[0], &best, false);
        }

        let scores: Vec<i32> = cities
            .iter()
            .map(|&city| self.context_score(city, group[0].text, signals))
            .collect();
        let max_score = *scores.iter().max().expect("分组非空");
        let winners: Vec<u32> = cities
            .iter()
            .zip(scores.iter())
            .filter(|(_, score)| **score == max_score)
            .map(|(city, _)| *city)
            .collect();

        if max_score > 0 {
            if winners.len() == 1 {
                return city_resolution(winners[0], &best, false);
            }
            let countries: BTreeSet<u16> = winners
                .iter()
                .map(|city| self.city_country[*city as usize])
                .collect();
            if countries.len() == 1 {
                return Resolution::Country(*countries.first().expect("非空"));
            }
            let city = self.fallback_city(&winners, doc_lang);
            return city_resolution(city, &best, true);
        }

        let countries: BTreeSet<u16> = cities
            .iter()
            .map(|city| self.city_country[*city as usize])
            .collect();
        if countries.len() == 1 {
            return Resolution::Country(*countries.first().expect("非空"));
        }
        let city = self.fallback_city(&cities, doc_lang);
        city_resolution(city, &best, true)
    }

    fn context_score(&self, city: u32, alias_text: u32, signals: &Signals) -> i32 {
        let country = self.city_country[city as usize];
        let mut score = 0;
        if signals
            .countries
            .get(&country)
            .is_some_and(|texts| texts.iter().any(|text| *text != alias_text))
        {
            score += 3;
        }
        if let Some(admin1) = self.gazetteer.cities[city as usize].admin1
            && signals
                .admin1
                .get(&admin1)
                .is_some_and(|texts| texts.iter().any(|text| *text != alias_text))
        {
            score += 2;
        }
        if signals
            .media
            .is_some_and(|media| media.strong && media.country == country)
        {
            score += 2;
        }
        score
    }

    fn fallback_city(&self, cities: &[u32], doc_lang: Lang) -> u32 {
        let mut sorted = cities.to_vec();
        sorted.sort_by(|left, right| {
            self.gazetteer.cities[*right as usize]
                .population
                .cmp(&self.gazetteer.cities[*left as usize].population)
                .then_with(|| left.cmp(right))
        });
        let top = sorted[0];
        if let Some(&second) = sorted.get(1) {
            let top_population = u64::from(self.gazetteer.cities[top as usize].population);
            let second_population = u64::from(self.gazetteer.cities[second as usize].population);
            // 人口接近时，优先与文档主语言一致的国家。
            if second_population > 0 && top_population < second_population * 2 {
                let matching: Vec<u32> = cities
                    .iter()
                    .copied()
                    .filter(|city| {
                        self.country_matches_lang(self.city_country[*city as usize], doc_lang)
                    })
                    .collect();
                if !matching.is_empty() {
                    return self.most_populous(&matching);
                }
            }
        }
        top
    }

    fn country_matches_lang(&self, country: u16, lang: Lang) -> bool {
        let Some(record) = self.gazetteer.countries.get(country as usize) else {
            return false;
        };
        let primary = record
            .languages
            .split(',')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match lang {
            Lang::En => primary.starts_with("en"),
            Lang::Zh => primary.starts_with("zh") || primary == "cmn" || primary == "yue",
            Lang::Fr => primary.starts_with("fr"),
            Lang::De => primary.starts_with("de"),
            Lang::Es => primary.starts_with("es"),
            Lang::Unknown => false,
        }
    }

    fn most_populous(&self, cities: &[u32]) -> u32 {
        *cities
            .iter()
            .max_by(|left, right| {
                self.gazetteer.cities[**left as usize]
                    .population
                    .cmp(&self.gazetteer.cities[**right as usize].population)
                    .then_with(|| right.cmp(left))
            })
            .expect("候选非空")
    }

    fn city_confidence(
        &self,
        city: u32,
        country: u16,
        base: f32,
        signals: &Signals,
        neighbor_counts: &BTreeMap<u16, u32>,
    ) -> f32 {
        let mut confidence = base;
        if signals.countries.contains_key(&country) {
            confidence += 0.06;
        }
        if let Some(admin1) = self.gazetteer.cities[city as usize].admin1
            && signals.admin1.contains_key(&admin1)
        {
            confidence += 0.06;
        }
        if signals
            .media
            .is_some_and(|media| media.strong && media.country == country)
        {
            confidence += 0.04;
        }
        let neighbors = neighbor_counts.get(&country).copied().unwrap_or(0);
        if neighbors > 1 {
            confidence += 0.02 * f32::from(neighbors.min(3) as u16 - 1);
        }
        round4(confidence.min(0.99))
    }

    /// 媒体所在国：通用 ccTLD 只作弱信号。
    fn media_signal(&self, canonical_url: &str) -> Option<MediaSignal> {
        let url = url::Url::parse(canonical_url).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        let (tld, country) = self
            .tlds
            .iter()
            .find(|(tld, _)| host.ends_with(tld))
            .map(|(tld, country)| (tld.as_str(), *country))?;
        Some(MediaSignal {
            country,
            strong: !GENERIC_TLDS.contains(&tld),
        })
    }

    /// 地名线索 → 地点提及。国家码、距离与名称命中共同决定置信度；
    /// 只有国家码时绝不伪造城市。
    fn hint_mentions(&self, doc: &NormalizedDocument, signals: &Signals) -> Vec<MentionDraft> {
        let mut drafts = Vec::new();
        for hint in &doc.geo_hints {
            if !hint.lat.is_finite() || !hint.lon.is_finite() {
                continue;
            }
            if !(-90.0..=90.0).contains(&hint.lat) || !(-180.0..=180.0).contains(&hint.lon) {
                continue;
            }
            let hint_country = hint
                .country
                .as_ref()
                .and_then(|code| self.country_by_code.get(code.as_str()).copied());
            let feature = hint.feature.as_deref();

            if let Some(drafts_) = self.country_or_state_hint(hint, feature, hint_country) {
                drafts.extend(drafts_);
                continue;
            }

            self.city_hint(hint, hint_country, signals, &mut drafts);
        }
        drafts
    }

    /// 国家/行政区类型线索：只产国家，不产城市。
    fn country_or_state_hint(
        &self,
        hint: &pinfall_types::GeoHint,
        feature: Option<&str>,
        hint_country: Option<u16>,
    ) -> Option<Vec<MentionDraft>> {
        let folded = fold(&hint.name);
        let named_countries = if folded.is_empty() {
            BTreeSet::new()
        } else {
            self.name_countries(&folded)
        };
        if feature == Some("country") {
            let country = match hint_country {
                Some(code_country) => {
                    let method = if named_countries.contains(&code_country) {
                        Method::GeoHintExact
                    } else {
                        Method::GeoHintCountry
                    };
                    (code_country, method)
                }
                None => {
                    if named_countries.len() != 1 {
                        return None;
                    }
                    (
                        *named_countries.first().expect("已确认唯一"),
                        Method::GeoHintExact,
                    )
                }
            };
            return Some(vec![self.country_draft(country.0, country.1, false)]);
        }
        if feature == Some("state") {
            let named_admin_countries: BTreeSet<u16> = if folded.is_empty() {
                BTreeSet::new()
            } else {
                self.name_admin_countries(&folded)
            };
            let country = match hint_country {
                Some(code_country) => Some(code_country),
                None => {
                    if named_admin_countries.len() == 1 {
                        named_admin_countries.first().copied()
                    } else if named_countries.len() == 1 {
                        named_countries.first().copied()
                    } else {
                        None
                    }
                }
            }?;
            return Some(vec![self.country_draft(
                country,
                Method::GeoHintCountry,
                false,
            )]);
        }
        None
    }

    fn country_draft(&self, country: u16, method: Method, rolled_up: bool) -> MentionDraft {
        MentionDraft {
            place: PlaceRef::Country(country),
            confidence: method.base_confidence(),
            method,
            rolled_up,
            country_conflict: false,
        }
    }

    /// 城市类线索：名称命中优先，其次坐标最近城市，最后退回国家。
    fn city_hint(
        &self,
        hint: &pinfall_types::GeoHint,
        hint_country: Option<u16>,
        signals: &Signals,
        drafts: &mut Vec<MentionDraft>,
    ) {
        let folded = fold(&hint.name);
        let named_cities = if folded.is_empty() {
            Vec::new()
        } else {
            self.name_cities(&folded)
        };
        if !named_cities.is_empty() {
            let radius = f64::from(self.hint_radius_km);
            let consistent: Vec<u32> = named_cities
                .iter()
                .copied()
                .filter(|city| {
                    hint_country.is_none_or(|country| self.city_country[*city as usize] == country)
                })
                // 名称与坐标必须互相印证：坐标离该城市过远时不采信名称。
                .filter(|city| {
                    hint_distance(hint, &self.gazetteer.cities[*city as usize]) <= radius
                })
                .collect();
            if let Some(city) = self.closest_to(&consistent, hint) {
                drafts.push(MentionDraft {
                    place: PlaceRef::City(city),
                    confidence: Method::GeoHintExact.base_confidence(),
                    method: Method::GeoHintExact,
                    rolled_up: false,
                    country_conflict: false,
                });
                return;
            }
            if let Some(code_country) = hint_country {
                // 名称命中的城市与来源国家码冲突：默认抑制城市，只保留来源国家。
                let conflict_city = named_cities
                    .iter()
                    .copied()
                    .filter(|city| self.city_country[*city as usize] != code_country)
                    .min_by_key(|city| {
                        let record = &self.gazetteer.cities[*city as usize];
                        (
                            hint_distance(hint, record) as i64,
                            std::cmp::Reverse(record.population),
                            *city,
                        )
                    });
                if let Some(city) = conflict_city
                    && signals.supports_city(
                        self.city_country[city as usize],
                        self.gazetteer.cities[city as usize].admin1,
                    )
                {
                    drafts.push(MentionDraft {
                        place: PlaceRef::City(city),
                        confidence: Method::GeoHintConflict.base_confidence(),
                        method: Method::GeoHintConflict,
                        rolled_up: false,
                        country_conflict: true,
                    });
                }
                drafts.push(self.country_draft(code_country, Method::GeoHintCountry, false));
                return;
            }
        }

        match self.nearest_city(f64::from(hint.lat), f64::from(hint.lon), hint_country) {
            Some((distance, city)) if distance <= HINT_EXACT_RADIUS_KM => {
                drafts.push(MentionDraft {
                    place: PlaceRef::City(city),
                    confidence: Method::GeoHintNear.base_confidence(),
                    method: Method::GeoHintNear,
                    rolled_up: false,
                    country_conflict: false,
                });
            }
            Some((_, city)) => {
                drafts.push(MentionDraft {
                    place: PlaceRef::City(city),
                    confidence: Method::GeoHintApprox.base_confidence(),
                    method: Method::GeoHintApprox,
                    rolled_up: false,
                    country_conflict: false,
                });
            }
            None => {
                if let Some(country) = hint_country {
                    drafts.push(self.country_draft(country, Method::GeoHintCountry, false));
                } else if named_cities.is_empty() {
                    // 没有名称命中、没有国家码、坐标也不靠近任何城市：不猜测。
                }
            }
        }
    }

    /// 按名称查国家下标。
    fn name_countries(&self, folded: &str) -> BTreeSet<u16> {
        let mut countries = BTreeSet::new();
        for hit in self.index.scan(&self.gazetteer, folded, false) {
            for entry in self.gazetteer.alias_entries(hit.text as usize) {
                if let crate::model::AliasTarget::Country(country) = entry.target {
                    countries.insert(country);
                }
            }
        }
        countries
    }

    /// 按名称查行政区所属国家下标。
    fn name_admin_countries(&self, folded: &str) -> BTreeSet<u16> {
        let mut countries = BTreeSet::new();
        for hit in self.index.scan(&self.gazetteer, folded, false) {
            for entry in self.gazetteer.alias_entries(hit.text as usize) {
                if let crate::model::AliasTarget::Admin1(admin) = entry.target {
                    countries.insert(self.gazetteer.admin1[admin as usize].country);
                }
            }
        }
        countries
    }

    /// 按名称查城市下标。
    fn name_cities(&self, folded: &str) -> Vec<u32> {
        let mut cities = BTreeSet::new();
        for hit in self.index.scan(&self.gazetteer, folded, false) {
            for entry in self.gazetteer.alias_entries(hit.text as usize) {
                if let crate::model::AliasTarget::City(city) = entry.target {
                    cities.insert(city);
                }
            }
        }
        cities.into_iter().collect()
    }

    /// 名称命中多个城市时，取离线索坐标最近的一个（并列取城市下标小者）。
    fn closest_to(&self, candidates: &[u32], hint: &pinfall_types::GeoHint) -> Option<u32> {
        candidates.iter().copied().min_by(|left, right| {
            let left_record = &self.gazetteer.cities[*left as usize];
            let right_record = &self.gazetteer.cities[*right as usize];
            hint_distance(hint, left_record)
                .total_cmp(&hint_distance(hint, right_record))
                .then_with(|| left.cmp(right))
        })
    }

    /// 最近城市；`country` 给出时只在同一国家内查找，半径由 `hint_radius_km` 决定。
    fn nearest_city(&self, lat: f64, lon: f64, country: Option<u16>) -> Option<(f64, u32)> {
        let mut best: Option<(f64, u32)> = None;
        let radius = f64::from(self.hint_radius_km);
        for (index, city) in self.gazetteer.cities.iter().enumerate() {
            if country.is_some_and(|wanted| wanted != city.country) {
                continue;
            }
            let distance = haversine_km(lat, lon, f64::from(city.lat), f64::from(city.lon));
            if distance <= radius
                && best
                    .as_ref()
                    .is_none_or(|(best_distance, _)| distance < *best_distance)
            {
                best = Some((distance, index as u32));
            }
        }
        best
    }

    fn finish(&self, drafts: Vec<MentionDraft>) -> Vec<PlaceMention> {
        let mut merged: BTreeMap<PlaceRef, MentionDraft> = BTreeMap::new();
        for draft in drafts {
            merged
                .entry(draft.place)
                .and_modify(|existing| {
                    let better = draft.confidence > existing.confidence
                        || (draft.confidence == existing.confidence
                            && existing.rolled_up
                            && !draft.rolled_up);
                    if better {
                        *existing = draft;
                    }
                })
                .or_insert(draft);
        }

        let mut mentions: Vec<PlaceMention> = merged
            .values()
            .map(|draft| self.to_mention(*draft))
            .collect();
        mentions.sort_by(|left, right| {
            right
                .confidence
                .total_cmp(&left.confidence)
                .then_with(|| left.place.cmp(&right.place))
        });
        mentions
    }

    fn to_mention(&self, draft: MentionDraft) -> PlaceMention {
        match draft.place {
            PlaceRef::Country(country_index) => {
                let country = &self.gazetteer.countries[country_index as usize];
                PlaceMention {
                    place: PlaceId::Country(
                        CountryCode::new(&country.code).expect("地名库已校验国家码"),
                    ),
                    name_en: self.gazetteer.name(country.name_en).to_owned(),
                    name_zh: self.gazetteer.name(country.name_zh).to_owned(),
                    lat: round4(country.lat),
                    lon: round4(country.lon),
                    confidence: round4(draft.confidence),
                    method: draft.method,
                    rolled_up: draft.rolled_up,
                    country_conflict: draft.country_conflict,
                }
            }
            PlaceRef::City(city_index) => {
                let city = &self.gazetteer.cities[city_index as usize];
                PlaceMention {
                    place: PlaceId::City(CityId::new(city.id).expect("地名库已校验城市编号")),
                    name_en: self.gazetteer.name(city.name_en).to_owned(),
                    name_zh: self.gazetteer.name(city.name_zh).to_owned(),
                    lat: round4(city.lat),
                    lon: round4(city.lon),
                    confidence: round4(draft.confidence),
                    method: draft.method,
                    rolled_up: draft.rolled_up,
                    country_conflict: draft.country_conflict,
                }
            }
        }
    }
}

impl PlaceAnchorer for GazetteerAnchorer {
    fn anchor(&self, doc: &NormalizedDocument) -> Vec<PlaceMention> {
        self.anchor_document(doc)
    }
}

#[derive(Debug, Clone, Copy)]
struct CityHit {
    text: u32,
    city: u32,
    method: Method,
}

enum Resolution {
    City {
        city: u32,
        method: Method,
        /// 由人口回退/歧义消解得到：不得冒充精确城市，必须上卷国家。
        ambiguous: bool,
    },
    Country(u16),
}

fn city_resolution(city: u32, methods: &BTreeMap<u32, Method>, ambiguous: bool) -> Resolution {
    Resolution::City {
        city,
        method: *methods.get(&city).expect("候选城市必然有方法"),
        ambiguous,
    }
}

fn method_for(kind: u8, alias_lang: u8, doc_lang: Lang) -> Method {
    match kind {
        ALIAS_CANONICAL_EN | ALIAS_CANONICAL_ZH => {
            // 地名库只有英文（拉丁转写）与中文两套规范别名；法/德/西文档使用的仍是
            // 拉丁别名表，因此与英文同样判 ExactAlias，和 `Lang` 扩展前的行为一致。
            let same_language = match doc_lang {
                Lang::En | Lang::Fr | Lang::De | Lang::Es => alias_lang == LANG_EN,
                Lang::Zh => alias_lang == LANG_ZH,
                Lang::Unknown => true,
            };
            if same_language {
                Method::ExactAlias
            } else {
                Method::OfficialTranslation
            }
        }
        _ => Method::PartialMatch,
    }
}

/// 线索坐标到城市坐标的距离（公里）。
fn hint_distance(hint: &pinfall_types::GeoHint, city: &crate::model::CityRecord) -> f64 {
    haversine_km(
        f64::from(hint.lat),
        f64::from(hint.lon),
        f64::from(city.lat),
        f64::from(city.lon),
    )
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const EARTH_RADIUS_KM: f64 = 6_371.0;
    let phi1 = lat1.to_radians();
    let phi2 = lat2.to_radians();
    let delta_phi = (lat2 - lat1).to_radians();
    let delta_lambda = (lon2 - lon1).to_radians();
    let a = (delta_phi / 2.0).sin().powi(2)
        + phi1.cos() * phi2.cos() * (delta_lambda / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_KM * a.sqrt().asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_mapping_matches_contract() {
        assert_eq!(
            method_for(ALIAS_CANONICAL_EN, LANG_EN, Lang::En),
            Method::ExactAlias
        );
        assert_eq!(
            method_for(ALIAS_CANONICAL_EN, LANG_EN, Lang::Zh),
            Method::OfficialTranslation
        );
        assert_eq!(
            method_for(ALIAS_CANONICAL_ZH, LANG_ZH, Lang::En),
            Method::OfficialTranslation
        );
        assert_eq!(
            method_for(crate::model::ALIAS_ALTERNATE, LANG_EN, Lang::En),
            Method::PartialMatch
        );
    }

    #[test]
    fn haversine_is_sane() {
        let paris_to_london = haversine_km(48.8566, 2.3522, 51.5074, -0.1278);
        assert!((paris_to_london - 343.0).abs() < 5.0);
    }

    #[test]
    fn cjk_fold_detection() {
        assert!(crate::fold::has_cjk("巴黎"));
        assert!(!crate::fold::has_cjk("Paris"));
    }

    fn anchorer() -> GazetteerAnchorer {
        GazetteerAnchorer::new(crate::model::tests_support::tiny_gazetteer())
            .expect("测试地名库合法")
    }

    fn hint(
        name: &str,
        lat: f32,
        lon: f32,
        feature: Option<&str>,
        country: Option<&str>,
    ) -> pinfall_types::GeoHint {
        pinfall_types::GeoHint {
            name: name.to_owned(),
            lat,
            lon,
            feature: feature.map(str::to_owned),
            country: country.map(|code| CountryCode::new(code).expect("合法")),
        }
    }

    fn doc(title: &str, hints: Vec<pinfall_types::GeoHint>) -> NormalizedDocument {
        NormalizedDocument {
            id: pinfall_types::DocId::from_url("https://news.example/hint"),
            source: pinfall_types::SourceId::new("test").expect("合法"),
            publisher: None,
            canonical_url: "https://news.example/hint".to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            time_quality: pinfall_types::TimeQuality::BatchOnly,
            fetched_at: chrono::Utc::now(),
            lang: Lang::En,
            geo_hints: hints,
        }
    }

    fn city(mentions: &[PlaceMention], id: i64) -> Option<&PlaceMention> {
        mentions
            .iter()
            .find(|mention| mention.place == PlaceId::City(CityId::new(id).expect("合法")))
    }

    fn country<'a>(mentions: &'a [PlaceMention], code: &str) -> Option<&'a PlaceMention> {
        mentions.iter().find(|mention| {
            mention.place == PlaceId::Country(CountryCode::new(code).expect("合法"))
        })
    }

    const LONDON: i64 = 2_643_743;
    const NEW_YORK: i64 = 5_128_581;

    #[test]
    fn hint_name_with_matching_country_is_exact() {
        let mentions = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("London", 51.5074, -0.1278, Some("city"), Some("GB"))],
        ));
        let london = city(&mentions, LONDON).expect("伦敦");
        assert_eq!(london.method, Method::GeoHintExact);
        assert_eq!(london.confidence, 0.95);
        assert!(!london.country_conflict);
        assert!(!london.rolled_up);
    }

    #[test]
    fn hint_name_with_conflicting_country_suppresses_city() {
        let mentions = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("London", 51.5074, -0.1278, Some("city"), Some("US"))],
        ));
        assert!(city(&mentions, LONDON).is_none(), "国家码冲突时不得产城市");
        let us = country(&mentions, "US").expect("来源国家码仍要落地");
        assert_eq!(us.method, Method::GeoHintCountry);
        assert_eq!(us.confidence, 0.9);
    }

    #[test]
    fn hint_conflict_with_document_context_keeps_low_confidence_city() {
        let mentions = anchorer().anchor(&doc(
            "US markets rally",
            vec![hint("New York", 40.7128, -74.006, Some("city"), Some("GB"))],
        ));
        let new_york = city(&mentions, NEW_YORK).expect("正文有美国上下文，城市可保留");
        assert_eq!(new_york.method, Method::GeoHintConflict);
        assert_eq!(new_york.confidence, 0.55);
        assert!(new_york.country_conflict);
        assert_eq!(
            country(&mentions, "GB").map(|mention| mention.method),
            Some(Method::GeoHintCountry)
        );
    }

    #[test]
    fn hint_distance_tiers() {
        let near = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("", 51.5074, -0.1278, Some("city"), None)],
        ));
        assert_eq!(
            city(&near, LONDON).map(|m| m.method),
            Some(Method::GeoHintNear)
        );

        let approx = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("", 51.8, -0.1278, Some("city"), None)],
        ));
        assert_eq!(
            city(&approx, LONDON).map(|m| m.method),
            Some(Method::GeoHintApprox)
        );

        let far = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("", 0.0, 0.0, Some("city"), Some("GB"))],
        ));
        assert!(city(&far, LONDON).is_none(), ">50 km 不得产城市");
        assert_eq!(
            country(&far, "GB").map(|m| m.method),
            Some(Method::GeoHintCountry)
        );
    }

    #[test]
    fn nearest_city_is_filtered_by_hint_country() {
        let mentions = anchorer().anchor(&doc(
            "Local council meets",
            vec![hint("", 51.5074, -0.1278, Some("city"), Some("US"))],
        ));
        assert!(
            city(&mentions, LONDON).is_none(),
            "英国坐标不得落到美国城市"
        );
        assert!(country(&mentions, "US").is_some());
    }

    #[test]
    fn hint_radius_comes_from_config_and_can_be_narrowed() {
        assert_eq!(anchorer().hint_radius_km(), 50.0);
        let narrow = anchorer().with_hint_radius_km(10.0);
        let mentions = narrow.anchor(&doc(
            "Local council meets",
            vec![hint("", 51.8, -0.1278, Some("city"), Some("GB"))],
        ));
        assert!(city(&mentions, LONDON).is_none(), "半径收窄后不应产城市");
        assert!(country(&mentions, "GB").is_some());
    }

    #[test]
    fn generic_tld_is_only_a_weak_media_signal() {
        let mut gazetteer = crate::model::tests_support::tiny_gazetteer();
        gazetteer.countries[1].tld = ".io".to_owned();
        let anchorer = GazetteerAnchorer::new(gazetteer).expect("测试地名库合法");
        assert_eq!(
            anchorer.media_signal("https://news.io/a"),
            Some(MediaSignal {
                country: 1,
                strong: false
            })
        );
        assert_eq!(
            anchorer.media_signal("https://news.uk/a"),
            Some(MediaSignal {
                country: 0,
                strong: true
            })
        );
    }

    #[test]
    fn generic_tld_adds_no_media_confidence() {
        let anchorer = anchorer();
        let city = 1u32; // London
        let empty = Signals {
            countries: BTreeMap::new(),
            admin1: BTreeMap::new(),
            media: None,
        };
        let neighbors = BTreeMap::new();
        let base = anchorer.city_confidence(
            city,
            0,
            Method::ExactAlias.base_confidence(),
            &empty,
            &neighbors,
        );
        let strong = Signals {
            media: Some(MediaSignal {
                country: 0,
                strong: true,
            }),
            ..empty.clone()
        };
        let weak = Signals {
            media: Some(MediaSignal {
                country: 0,
                strong: false,
            }),
            ..empty
        };
        assert!(
            anchorer.city_confidence(
                city,
                0,
                Method::ExactAlias.base_confidence(),
                &strong,
                &neighbors
            ) > base
        );
        assert_eq!(
            anchorer.city_confidence(
                city,
                0,
                Method::ExactAlias.base_confidence(),
                &weak,
                &neighbors
            ),
            base,
            "通用 ccTLD 只能是弱信号"
        );
    }

    #[test]
    fn country_only_hint_never_fabricates_city() {
        let mentions = anchorer().anchor(&doc(
            "Local officials meet",
            vec![hint("", 0.0, 0.0, Some("country"), Some("US"))],
        ));
        assert_eq!(
            country(&mentions, "US").map(|m| m.method),
            Some(Method::GeoHintCountry)
        );
        assert!(city(&mentions, NEW_YORK).is_none());
        assert!(city(&mentions, LONDON).is_none());
    }
}
