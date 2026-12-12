//! 离线夹具回放：把 S1 采集结果与 S2/S3/S4 已录制的确定性输出串成可重放流水线。
//!
//! 这不是算法实现：夹具只保存各阶段的输出并做一致性校验，用于无网络、可复现的
//! 端到端验收。线上实现由各层 crate 注入，pipeline 本身不依赖任何具体算法。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_types::{
    AlgoVersion, AnchoredDocument, DocId, Error as ContractError, HeatEngine, HeatField, HeatInput,
    KeywordExtractor, KeywordSet, NormalizedDocument, PlaceAnchorer, PlaceMention, RawItem,
    Result as ContractResult, Source, SourceId, Window,
};
use serde::Deserialize;
use tracing::error;

use crate::error::CassetteError;
use crate::pipeline::Pipeline;

/// 一条原始 URL 到规范化文档的映射。
#[derive(Debug, Clone, Deserialize)]
pub struct NormalizationRecord {
    /// 采集层给出的原始 URL。
    pub raw_url: String,
    /// 规范化后的文档。
    pub normalized: NormalizedDocument,
}

/// 离线夹具：一次窗口的完整阶段快照。
#[derive(Debug, Clone, Deserialize)]
pub struct Cassette {
    /// 数据源标识。
    pub source: SourceId,
    /// 夹具覆盖的窗口。
    pub window: Window,
    /// S1 离线采集的原始条目。
    pub items: Vec<RawItem>,
    /// S1 规范化输出。
    pub normalizations: Vec<NormalizationRecord>,
    /// S2 锚定输出。
    pub anchored: Vec<AnchoredDocument>,
    /// S3 关键词输出。
    pub keywords: KeywordSet,
    /// S4 热度输出。
    pub heatfield: HeatField,
}

impl Cassette {
    /// 从 JSON 文本加载并做完整性校验。
    pub fn from_json(raw: &str) -> Result<Self, CassetteError> {
        let cassette: Self = serde_json::from_str(raw)?;
        cassette.validate()?;
        Ok(cassette)
    }

    /// 编译期嵌入的默认离线夹具。
    pub fn embedded() -> Result<Self, CassetteError> {
        Self::from_json(include_str!("../fixtures/offline/cassette.json"))
    }

    /// 夹具窗口。
    pub fn window(&self) -> &Window {
        &self.window
    }

    /// 用夹具数据组装完整流水线。
    pub fn pipeline(&self) -> Pipeline {
        let source = self.source.clone();
        let items = self.items.clone();
        let normalization_map: BTreeMap<String, NormalizedDocument> = self
            .normalizations
            .iter()
            .map(|record| (record.raw_url.clone(), record.normalized.clone()))
            .collect();
        let anchored_map: BTreeMap<DocId, Vec<PlaceMention>> = self
            .anchored
            .iter()
            .map(|document| (document.doc.id, document.places.clone()))
            .collect();
        let window = self.window.clone();
        let keywords = self.keywords.clone();
        let field = self.heatfield.clone();

        Pipeline::new()
            .with_source(CassetteSource { id: source, items })
            .with_normalizer(move |item: &RawItem| {
                normalization_map.get(&item.url).cloned().ok_or_else(|| {
                    ContractError::InvalidConfig(format!(
                        "离线夹具缺少原始 URL 的规范化结果：{}",
                        item.url
                    ))
                })
            })
            .with_anchorer(CassetteAnchorer {
                places: anchored_map,
            })
            .with_keyword_extractor(CassetteExtractor {
                window: window.clone(),
                keywords: keywords.clone(),
            })
            .with_heat_engine(CassetteHeatEngine { window, field })
    }

    fn validate(&self) -> Result<(), CassetteError> {
        Window::new(
            self.window.start_utc,
            self.window.end_utc,
            self.window.granularity,
        )?;

        if self.items.is_empty() {
            return Err(CassetteError::Inconsistent("items 不能为空".to_owned()));
        }

        let mut urls = BTreeSet::new();
        for item in &self.items {
            if item.source != self.source {
                return Err(CassetteError::Inconsistent(format!(
                    "条目来源 {} 与夹具来源 {} 不一致",
                    item.source, self.source
                )));
            }
            if !urls.insert(item.url.clone()) {
                return Err(CassetteError::Inconsistent(format!(
                    "原始 URL 重复：{}",
                    item.url
                )));
            }
        }

        let mut normalized_by_id: BTreeMap<DocId, &NormalizedDocument> = BTreeMap::new();
        let mut normalized_urls = BTreeSet::new();
        let mut normalization_urls = BTreeSet::new();
        for record in &self.normalizations {
            if !urls.contains(&record.raw_url) {
                return Err(CassetteError::Inconsistent(format!(
                    "规范化记录的原始 URL 不在 items 中：{}",
                    record.raw_url
                )));
            }
            if !normalization_urls.insert(record.raw_url.clone()) {
                return Err(CassetteError::Inconsistent(format!(
                    "规范化记录的原始 URL 重复：{}",
                    record.raw_url
                )));
            }
            let document = &record.normalized;
            if document.source != self.source {
                return Err(CassetteError::Inconsistent(format!(
                    "文档 {} 的来源与夹具不一致",
                    document.id
                )));
            }
            if document.id != DocId::from_url(&document.canonical_url) {
                return Err(CassetteError::Inconsistent(format!(
                    "文档 {} 的 DocId 与 canonical_url 不匹配",
                    document.canonical_url
                )));
            }
            if !normalized_urls.insert(document.canonical_url.clone()) {
                return Err(CassetteError::Inconsistent(format!(
                    "规范化 URL 重复：{}",
                    document.canonical_url
                )));
            }
            match document.published_at {
                Some(at) if self.window.contains(at) => {}
                Some(_) => {
                    return Err(CassetteError::Inconsistent(format!(
                        "文档 {} 的发布时间不在夹具窗口内",
                        document.canonical_url
                    )));
                }
                None => {
                    return Err(CassetteError::Inconsistent(format!(
                        "文档 {} 缺少发布时间，无法归属窗口",
                        document.canonical_url
                    )));
                }
            }
            if normalized_by_id.insert(document.id, document).is_some() {
                return Err(CassetteError::Inconsistent(format!(
                    "规范化 DocId 重复：{}",
                    document.id
                )));
            }
        }
        for item in &self.items {
            if !self
                .normalizations
                .iter()
                .any(|record| record.raw_url == item.url)
            {
                return Err(CassetteError::Inconsistent(format!(
                    "原始条目缺少规范化结果：{}",
                    item.url
                )));
            }
        }

        let mut anchored_ids = BTreeSet::new();
        let mut mentioned_places = BTreeSet::new();
        for document in &self.anchored {
            let Some(normalized) = normalized_by_id.get(&document.doc.id) else {
                return Err(CassetteError::Inconsistent(format!(
                    "锚定文档 {} 没有对应的规范化文档",
                    document.doc.id
                )));
            };
            if **normalized != document.doc {
                return Err(CassetteError::Inconsistent(format!(
                    "锚定文档 {} 与规范化文档内容不一致",
                    document.doc.id
                )));
            }
            if !anchored_ids.insert(document.doc.id) {
                return Err(CassetteError::Inconsistent(format!(
                    "锚定文档重复：{}",
                    document.doc.id
                )));
            }
            for place in &document.places {
                mentioned_places.insert(place.place.clone());
            }
        }
        for id in normalized_by_id.keys() {
            if !anchored_ids.contains(id) {
                return Err(CassetteError::Inconsistent(format!(
                    "规范化文档 {id} 缺少锚定结果"
                )));
            }
        }

        if self.keywords.window != self.window {
            return Err(CassetteError::Inconsistent(
                "关键词窗口与夹具窗口不一致".to_owned(),
            ));
        }
        if self.heatfield.window != self.window {
            return Err(CassetteError::Inconsistent(
                "热度场窗口与夹具窗口不一致".to_owned(),
            ));
        }
        let expected_algo = AlgoVersion::current().to_string();
        if self.heatfield.algo_version != expected_algo {
            return Err(CassetteError::Inconsistent(format!(
                "夹具算法版本 {} 与当前 {} 不一致",
                self.heatfield.algo_version, expected_algo
            )));
        }
        self.heatfield
            .validate()
            .map_err(|err| CassetteError::Inconsistent(format!("热度场非法：{err}")))?;
        if self.heatfield.keywords != self.keywords.keywords {
            return Err(CassetteError::Inconsistent(
                "热度场关键词与关键词阶段输出不一致".to_owned(),
            ));
        }
        for cell in &self.heatfield.cells {
            if !mentioned_places.contains(&cell.place) {
                return Err(CassetteError::Inconsistent(format!(
                    "热度地点 {} 未出现在任何锚定文档中",
                    cell.place.display_token()
                )));
            }
        }

        Ok(())
    }
}

struct CassetteSource {
    id: SourceId,
    items: Vec<RawItem>,
}

impl Source for CassetteSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(
        &self,
        since: chrono::DateTime<chrono::Utc>,
        limit: usize,
    ) -> ContractResult<Vec<RawItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for item in &self.items {
            if item.published_at.is_some_and(|at| at >= since) {
                out.push(item.clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }
}

struct CassetteAnchorer {
    places: BTreeMap<DocId, Vec<PlaceMention>>,
}

impl PlaceAnchorer for CassetteAnchorer {
    fn anchor(&self, doc: &NormalizedDocument) -> Vec<PlaceMention> {
        match self.places.get(&doc.id) {
            Some(places) => places.clone(),
            None => {
                error!(
                    doc_id = %doc.id,
                    "离线夹具缺少该文档的锚定结果；夹具加载阶段本应拦截"
                );
                Vec::new()
            }
        }
    }
}

struct CassetteExtractor {
    window: Window,
    keywords: KeywordSet,
}

impl KeywordExtractor for CassetteExtractor {
    fn extract(&self, _docs: &[AnchoredDocument], window: &Window) -> ContractResult<KeywordSet> {
        if *window != self.window {
            return Err(ContractError::InvalidConfig(format!(
                "离线夹具只包含窗口 {}，无法为重放请求 {} 提供关键词",
                crate::error::window_token(&self.window),
                crate::error::window_token(window)
            )));
        }
        Ok(self.keywords.clone())
    }
}

struct CassetteHeatEngine {
    window: Window,
    field: HeatField,
}

impl HeatEngine for CassetteHeatEngine {
    fn compute(
        &self,
        input: &HeatInput,
        _config: &pinfall_types::HeatConfig,
    ) -> ContractResult<HeatField> {
        if input.window != self.window {
            return Err(ContractError::InvalidConfig(format!(
                "离线夹具只包含窗口 {}，无法为重放请求 {} 提供热度场",
                crate::error::window_token(&self.window),
                crate::error::window_token(&input.window)
            )));
        }
        Ok(self.field.clone())
    }
}
