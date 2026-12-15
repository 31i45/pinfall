//! 采集编排：从配置装配来源，统一走「限速 → 取回 → 规范化 → 去重」。

use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use pinfall_types::{NormalizedDocument, Source, SourceId};

use crate::config::{IngestConfig, SourceConfig};
use crate::dedupe::Deduper;
use crate::error::{IngestError, Result};
use crate::gdelt::GdeltGkgSource;
use crate::normalize::normalize_item;
use crate::rate_limit::RateLimiter;
use crate::rss::RssSource;
use crate::transport::{ThrottledTransport, Transport};

/// 单来源采集统计：抓取数、保留数、重复数与被拒明细。
#[derive(Debug, Clone)]
pub struct SourceStats {
    /// 来源标识。
    pub source: SourceId,
    /// 来源返回的原始条目数。
    pub fetched: usize,
    /// 通过规范化与去重后保留的文档数。
    pub kept: usize,
    /// 命中 URL 或同源标题指纹重复而丢弃的条目数。
    pub duplicates: usize,
    /// 规范化失败的条目（URL + 原因），绝不静默丢弃。
    pub rejected: Vec<String>,
}

/// 一轮采集结果。
#[derive(Debug, Default)]
pub struct Collected {
    /// 按来源顺序、来源内按原始顺序排列的规范化文档。
    pub docs: Vec<NormalizedDocument>,
    /// 与 `docs` 对应的来源统计。
    pub stats: Vec<SourceStats>,
}

impl Collected {
    /// 文档总数。
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// 是否没有任何文档。
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }
}

/// 采集器：持有来源列表与规模限制。
pub struct Collector {
    sources: Vec<Arc<dyn Source>>,
    max_items_per_source: usize,
}

impl Collector {
    /// 按配置装配来源；限速由 [`ThrottledTransport`] 统一施加。
    pub fn from_config(config: &IngestConfig, transport: Arc<dyn Transport>) -> Result<Self> {
        config.validate()?;
        let limiter = RateLimiter::new(
            config.rate_limit.per_domain_qps,
            config.rate_limit.global_qps,
            Instant::now(),
        )?;
        let throttled: Arc<dyn Transport> = Arc::new(ThrottledTransport::new(transport, limiter));

        let mut sources: Vec<Arc<dyn Source>> = Vec::new();
        for entry in config.enabled_sources() {
            let source: Arc<dyn Source> = match entry {
                SourceConfig::Rss {
                    id, url, lang_hint, ..
                } => Arc::new(RssSource::new(
                    SourceId::new(id)?,
                    parse_endpoint(url)?,
                    *lang_hint,
                    throttled.clone(),
                )),
                SourceConfig::GdeltGkg { id, url, .. } => Arc::new(GdeltGkgSource::new(
                    SourceId::new(id)?,
                    parse_endpoint(url)?,
                    throttled.clone(),
                )),
            };
            sources.push(source);
        }

        Ok(Self {
            sources,
            max_items_per_source: config.limits.max_items_per_source,
        })
    }

    /// 已装配（并已套上限速）的来源，供流水线直接注入。
    pub fn sources(&self) -> &[Arc<dyn Source>] {
        &self.sources
    }

    /// 直接注入已构造好的来源（测试与流水线联调用）。
    pub fn with_sources(
        sources: Vec<Arc<dyn Source>>,
        max_items_per_source: usize,
    ) -> Result<Self> {
        if max_items_per_source == 0 {
            return Err(IngestError::Config(
                "max_items_per_source 必须大于 0".to_owned(),
            ));
        }
        Ok(Self {
            sources,
            max_items_per_source,
        })
    }

    /// 拉取一窗口数据。
    ///
    /// 来源级失败（网络、解析）直接返回错误；条目级失败记入
    /// [`SourceStats::rejected`]，调用方可据此判断是否需要重跑。
    pub fn collect(&self, since: DateTime<Utc>) -> Result<Collected> {
        let mut deduper = Deduper::new();
        let mut collected = Collected::default();

        for source in &self.sources {
            let items = source.fetch(since, self.max_items_per_source)?;
            let fetched = items.len();
            let mut stats = SourceStats {
                source: source.id(),
                fetched,
                kept: 0,
                duplicates: 0,
                rejected: Vec::new(),
            };
            for item in items {
                let doc = match normalize_item(item, None) {
                    Ok(doc) => doc,
                    Err(err) => {
                        stats.rejected.push(err.to_string());
                        continue;
                    }
                };
                if deduper.accept(&doc) {
                    stats.kept += 1;
                    collected.docs.push(doc);
                } else {
                    stats.duplicates += 1;
                }
            }
            collected.stats.push(stats);
        }

        Ok(collected)
    }
}

fn parse_endpoint(raw: &str) -> Result<url::Url> {
    let parsed = url::Url::parse(raw).map_err(|_| IngestError::InvalidUrl {
        raw: raw.to_owned(),
        reason: "来源地址无法解析",
    })?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::StaticTransport;
    use pinfall_types::RawItem;

    struct FixedSource {
        id: SourceId,
        items: Vec<RawItem>,
    }

    impl Source for FixedSource {
        fn id(&self) -> SourceId {
            self.id.clone()
        }

        fn fetch(
            &self,
            _since: DateTime<Utc>,
            limit: usize,
        ) -> pinfall_types::Result<Vec<RawItem>> {
            Ok(self.items.iter().take(limit).cloned().collect())
        }
    }

    fn item(url: &str, title: &str) -> RawItem {
        RawItem {
            source: SourceId::new("fixed.feed").expect("合法"),
            publisher: None,
            url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            time_quality: pinfall_types::TimeQuality::BatchOnly,
            lang_hint: None,
            fetched_at: Utc::now(),
            geo_hints: Vec::new(),
        }
    }

    #[test]
    fn rejects_zero_limit() {
        assert!(Collector::with_sources(Vec::new(), 0).is_err());
    }

    #[test]
    fn keeps_order_and_reports_rejections() {
        let source = Arc::new(FixedSource {
            id: SourceId::new("fixed.feed").expect("合法"),
            items: vec![
                item("https://example.com/a?utm_source=x", "央行降息"),
                item("not a url", "坏链接"),
                item("https://example.com/a", "央行降息"),
                item("https://example.com/b", "央行降息"),
            ],
        });
        let collector = Collector::with_sources(vec![source], 10).expect("合法限制");
        let collected = collector.collect(Utc::now()).expect("来源无错误");
        assert_eq!(collected.docs.len(), 1);
        assert_eq!(collected.docs[0].canonical_url, "https://example.com/a");
        let stats = &collected.stats[0];
        assert_eq!(stats.fetched, 4);
        assert_eq!(stats.kept, 1);
        assert_eq!(stats.duplicates, 2);
        assert_eq!(stats.rejected.len(), 1);
        assert!(
            stats.rejected[0].contains("not a url"),
            "{:?}",
            stats.rejected
        );
    }

    #[test]
    fn builds_sources_from_config() {
        let config = IngestConfig::from_json(
            r#"{"version":1,"user_agent":"Pinfall/0.1","sources":[
                {"kind":"rss","id":"a.rss","url":"https://example.com/rss"},
                {"kind":"gdelt_gkg","id":"gdelt.gkg","url":"https://data.example/gkg.csv.zip"}]}"#,
        )
        .expect("合法配置");
        let transport: Arc<dyn Transport> = Arc::new(StaticTransport::new());
        let collector = Collector::from_config(&config, transport).expect("可装配");
        assert_eq!(collector.sources.len(), 2);

        // 回放缺失时必须是硬错误，而不是空结果。
        let err = collector.collect(Utc::now()).expect_err("回放无数据");
        assert!(matches!(err, IngestError::Contract(_)), "{err}");
    }
}
