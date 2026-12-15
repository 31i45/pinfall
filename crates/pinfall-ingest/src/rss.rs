//! RSS / Atom 适配器：`ureq` 取回，`feed-rs` 解析，输出原始条目。
//!
//! 只做「取回 + 抽取字段」，URL 规范化与去重由 [`crate::collector::Collector`] 统一处理，
//! 保证两类来源（RSS、GDELT）走同一条质量闸门。
//!
//! 格式判定只看**内容**：`feed-rs` 按 XML 根元素分发（`rss` → RSS 2.0/0.9x、
//! `RDF` → RSS 1.0、`feed` → Atom），`Transport` 只返回字节、不返回头。
//! 因此 `application/xhtml+xml` 之类错误/古怪的 `Content-Type`（africanews）不会影响解析。

use std::sync::Arc;

use chrono::{DateTime, Utc};
use feed_rs::model::{Entry, Link};
use pinfall_types::{Lang, PublisherId, RawItem, Source, SourceId, TimeQuality};

use crate::error::{IngestError, Result};
use crate::transport::Transport;

/// RSS / Atom 订阅源。
pub struct RssSource {
    id: SourceId,
    url: url::Url,
    lang_hint: Option<Lang>,
    transport: Arc<dyn Transport>,
}

impl RssSource {
    /// 构造订阅源。
    pub fn new(
        id: SourceId,
        url: url::Url,
        lang_hint: Option<Lang>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            id,
            url,
            lang_hint,
            transport,
        }
    }

    /// 订阅源地址。
    pub fn feed_url(&self) -> &str {
        self.url.as_str()
    }

    /// 拉取并解析，返回 [`IngestError`] 结构化错误。
    pub fn fetch_raw(&self, since: DateTime<Utc>, limit: usize) -> Result<Vec<RawItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let bytes = self.transport.get(self.url.as_str())?;
        self.parse_bytes(&bytes, since, limit)
    }

    /// 解析已取回的 XML；测试与回放都走这里。
    ///
    /// 解析只看字节内容与根元素（`rss` / `RDF` / `feed`），**不看 `Content-Type`**：
    /// 传输层不返回响应头，africanews 那种「`application/xhtml+xml` + RSS 正文」的
    /// 响应因此和普通 RSS 走同一条路径。
    ///
    /// `limit` 是配置里的 `limits.max_items_per_source`。条目数超过上限时只取前
    /// `limit` 条，并打一条 WARN（含来源与总数），避免「悄悄少了 100 条」。
    pub fn parse_bytes(
        &self,
        bytes: &[u8],
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<RawItem>> {
        let feed = feed_rs::parser::parse(bytes).map_err(|err| IngestError::Feed {
            url: self.url.to_string(),
            message: err.to_string(),
        })?;
        let available = feed.entries.len();
        let fetched_at = Utc::now();
        let mut items = Vec::new();
        let mut truncated = false;
        for (index, entry) in feed.entries.into_iter().enumerate() {
            if items.len() >= limit {
                truncated = true;
                break;
            }
            let item =
                self.entry_to_item(entry, fetched_at)
                    .map_err(|message| IngestError::Feed {
                        url: self.url.to_string(),
                        message: format!("entry {}: {message}", index + 1),
                    })?;
            if item.published_at.is_some_and(|published| published < since) {
                continue;
            }
            items.push(item);
        }
        if truncated {
            tracing::warn!(
                source = %self.id,
                url = %self.url,
                entries = available,
                limit,
                kept = items.len(),
                "来源条目数超过 max_items_per_source，已按配置上限截断"
            );
        }
        Ok(items)
    }

    fn entry_to_item(
        &self,
        entry: Entry,
        fetched_at: DateTime<Utc>,
    ) -> std::result::Result<RawItem, String> {
        let href = entry_href(&entry).ok_or_else(|| "missing usable link".to_owned())?;
        // 相对链接按订阅源地址解析；解析不了说明这条记录不可用。
        let absolute = self
            .url
            .join(&href)
            .map_err(|error| format!("invalid link: {error}"))?
            .to_string();

        let title = entry
            .title
            .map(|text| text.content)
            .ok_or_else(|| "missing title".to_owned())?;
        if title.trim().is_empty() {
            return Err("blank title".to_owned());
        }
        let summary = entry
            .summary
            .map(|text| text.content)
            .filter(|text| !text.trim().is_empty());

        // `feed-rs` 3.x 用 `jiff::ZonedDateTime`；这里只取时间戳，不引入 jiff 依赖。
        let published_at = entry.published.or(entry.updated).and_then(|zoned| {
            let timestamp = zoned.timestamp();
            DateTime::<Utc>::from_timestamp(
                timestamp.as_second(),
                timestamp.subsec_nanosecond().max(0) as u32,
            )
        });
        let time_quality = match published_at {
            // 只有日期时解析出的时刻是 00:00:00，按 DayOnly 处理。
            Some(at) if at.timestamp().rem_euclid(86_400) == 0 => TimeQuality::DayOnly,
            Some(_) => TimeQuality::PreciselyPublished,
            None => TimeQuality::BatchOnly,
        };
        let publisher = PublisherId::from_url_str(&absolute);

        Ok(RawItem {
            source: self.id.clone(),
            publisher,
            url: absolute,
            title,
            summary,
            published_at,
            time_quality,
            lang_hint: self.lang_hint,
            fetched_at,
            geo_hints: Vec::new(),
        })
    }
}

/// 取条目正文链接：优先 `rel="alternate"`，其次无 `rel` 的第一条。
fn entry_href(entry: &Entry) -> Option<String> {
    let usable = |link: &&Link| !link.href.trim().is_empty();
    entry
        .links
        .iter()
        .find(|link| link.rel.as_deref() == Some("alternate") && usable(link))
        .or_else(|| {
            entry
                .links
                .iter()
                .find(|link| link.rel.is_none() && usable(link))
        })
        .or_else(|| entry.links.iter().find(|link| usable(link)))
        .map(|link| link.href.clone())
}

impl Source for RssSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> pinfall_types::Result<Vec<RawItem>> {
        self.fetch_raw(since, limit)
            .map_err(|err| err.to_contract_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_alternate_link_first() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom">
              <title>t</title><id>urn:1</id><updated>2026-01-01T00:00:00Z</updated>
              <entry>
                <title>标题</title><id>urn:2</id><updated>2026-01-01T00:00:00Z</updated>
                <link rel="self" href="https://example.com/self"/>
                <link rel="alternate" href="https://example.com/post"/>
              </entry>
            </feed>"#;
        let feed = feed_rs::parser::parse(atom.as_bytes()).expect("合法 Atom");
        let href = entry_href(feed.entries.first().expect("有条目")).expect("有链接");
        assert_eq!(href, "https://example.com/post");
    }

    #[test]
    fn malformed_entry_is_an_explicit_error_not_an_empty_success() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom">
              <title>t</title><id>urn:1</id><updated>2026-01-01T00:00:00Z</updated>
              <entry>
                <title>valid</title><id>urn:2</id><updated>2026-01-01T00:00:00Z</updated>
                <link href="https://example.com/valid"/>
              </entry>
              <entry>
                <id>urn:3</id><updated>2026-01-01T00:00:00Z</updated>
                <link href="https://example.com/missing-title"/>
              </entry>
            </feed>"#;
        let source = RssSource::new(
            SourceId::new("test.rss").expect("合法来源"),
            url::Url::parse("https://example.com/feed.xml").expect("合法地址"),
            Some(Lang::En),
            Arc::new(crate::transport::StaticTransport::new()),
        );

        let error = source
            .parse_bytes(atom.as_bytes(), DateTime::<Utc>::UNIX_EPOCH, 10)
            .expect_err("缺标题条目不得静默消失");
        assert!(error.to_string().contains("entry 2"), "{error}");
        assert!(error.to_string().contains("title"), "{error}");
    }

    fn rss_source() -> RssSource {
        RssSource::new(
            SourceId::new("test.rss").expect("合法来源"),
            url::Url::parse("https://feed.example/rss").expect("合法地址"),
            Some(Lang::En),
            Arc::new(crate::transport::StaticTransport::new()),
        )
    }

    /// `science.org` / `nature.com` 的实际订阅源是 RSS 1.0（RDF），不是 RSS 2.0。
    ///
    /// 夹具 `fixtures/ingest/rss1/nature.rss` 是按规范手工构造的最小样本（没有出网条件，
    /// 不是真实录制），这里证明 ingest 能按根元素 `rdf:RDF` 分发并取出条目。
    #[test]
    fn rdf_root_feed_is_parsed_with_entries() {
        const RDF: &[u8] = include_bytes!("../../../fixtures/ingest/rss1/nature.rss");

        // 1) feed-rs 确实走的是 RSS 1.0 分支，而不是「碰巧当 RSS 2.0 解析」。
        let feed = feed_rs::parser::parse(RDF).expect("RDF 必须可解析");
        assert_eq!(
            feed.feed_type,
            feed_rs::model::FeedType::RSS1,
            "根元素 rdf:RDF 必须分发到 RSS 1.0 解析器"
        );
        assert_eq!(feed.entries.len(), 3, "夹具含 3 个 item");

        // 2) 两个真实 RDF 源（science / nature）都走同一条 ingest 路径。
        for (id, url) in [
            ("nature", "https://www.nature.com/nature.rss"),
            ("science", "https://www.science.org/rss/news_current.xml"),
        ] {
            let source = RssSource::new(
                SourceId::new(id).expect("合法来源"),
                url::Url::parse(url).expect("合法地址"),
                Some(Lang::En),
                Arc::new(crate::transport::StaticTransport::new()),
            );
            let items = source
                .parse_bytes(RDF, DateTime::<Utc>::UNIX_EPOCH, 50)
                .expect("RDF 必须能解析成条目");
            assert_eq!(items.len(), 3, "{id}: 3 个 item 都要保留");
            assert_eq!(
                items[0].title,
                "Deep-sea vents host an unexpected nitrogen cycle"
            );
            assert_eq!(items[0].url, "https://www.nature.com/articles/fixture-0001");
            // RSS 1.0 用 dc:date（ISO 8601），不是 pubDate。
            assert_eq!(
                items[0].published_at.expect("dc:date").to_rfc3339(),
                "2026-12-10T15:30:00+00:00"
            );
            assert_eq!(items[0].time_quality, TimeQuality::PreciselyPublished);
            assert_eq!(
                items[0]
                    .publisher
                    .as_ref()
                    .map(|publisher| publisher.as_str()),
                Some("nature.com")
            );
            // 没有 dc:date 的条目仍然保留，时间质量降级为批次时间。
            assert_eq!(items[2].published_at, None);
            assert_eq!(items[2].time_quality, TimeQuality::BatchOnly);
        }

        // 3) 上限按条目数截断，不报错（配置口径，不是解析失败）。
        let source = RssSource::new(
            SourceId::new("nature").expect("合法来源"),
            url::Url::parse("https://www.nature.com/nature.rss").expect("合法地址"),
            Some(Lang::En),
            Arc::new(crate::transport::StaticTransport::new()),
        );
        let capped = source
            .parse_bytes(RDF, DateTime::<Utc>::UNIX_EPOCH, 2)
            .expect("截断不是错误");
        assert_eq!(capped.len(), 2);
    }

    /// 已知限制（feed-rs 3.1.0）：RSS 1.0 的 item 只有 `rdf:about` 而没有 `<link>` 时，
    /// `feed-rs` 直接丢弃该条目。这里把行为写成断言，避免以后误以为「RDF 全部支持」。
    #[test]
    fn rdf_item_without_link_is_dropped_by_feed_rs() {
        const NO_LINK: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                     xmlns="http://purl.org/rss/1.0/"
                     xmlns:dc="http://purl.org/dc/elements/1.1/">
              <channel rdf:about="https://www.science.org/rss/news_current.xml">
                <title>Science</title><link>https://www.science.org</link>
                <description>d</description>
              </channel>
              <item rdf:about="https://www.science.org/doi/fixture-1">
                <title>Only rdf:about</title>
                <dc:date>2026-12-10T10:00:00Z</dc:date>
              </item>
            </rdf:RDF>"#;
        let feed = feed_rs::parser::parse(NO_LINK.as_bytes()).expect("RDF 根可解析");
        assert_eq!(feed.feed_type, feed_rs::model::FeedType::RSS1);
        assert!(
            feed.entries.is_empty(),
            "feed-rs 会丢弃没有 <link> 的 RSS 1.0 条目；这不是我们的分支，记录为已知限制"
        );
        let source = RssSource::new(
            SourceId::new("science").expect("合法来源"),
            url::Url::parse("https://www.science.org/rss/news_current.xml").expect("合法地址"),
            Some(Lang::En),
            Arc::new(crate::transport::StaticTransport::new()),
        );
        let items = source
            .parse_bytes(NO_LINK.as_bytes(), DateTime::<Utc>::UNIX_EPOCH, 10)
            .expect("空结果不是错误");
        assert!(items.is_empty(), "该形态的来源会返回 0 条，由来源状态记录");
    }

    /// africanews 的响应头是 `application/xhtml+xml`，正文却是 RSS 2.0。
    ///
    /// 传输层只交字节、不交响应头，解析只看根元素，所以这类响应不会因为 Content-Type
    /// 被拒。这个测试锁住「解析路径与 Content-Type 无关」这一事实。
    #[test]
    fn content_type_is_not_part_of_the_parse_path() {
        const AFRICANEWS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0"><channel>
              <title>Africanews</title><link>https://www.africanews.com</link>
              <description>d</description>
              <item>
                <title>Sahel irrigation project expands</title>
                <link>https://www.africanews.com/2026/12/10/sahel-irrigation</link>
                <pubDate>Thu, 10 Dec 2026 12:00:00 GMT</pubDate>
              </item>
            </channel></rss>"#;
        let url = "https://www.africanews.com/feed/rss";
        let transport: Arc<dyn Transport> =
            Arc::new(crate::transport::StaticTransport::new().insert(url, AFRICANEWS.as_bytes()));
        let source = RssSource::new(
            SourceId::new("africanews").expect("合法来源"),
            url::Url::parse(url).expect("合法地址"),
            Some(Lang::En),
            transport,
        );
        let items = source
            .fetch_raw(DateTime::<Utc>::UNIX_EPOCH, 10)
            .expect("Content-Type 不参与判定，RSS 正文必须能解析");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Sahel irrigation project expands");
    }

    #[test]
    fn precise_and_day_only_rss_times_are_distinguished() {
        let rss = r#"<?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0"><channel>
              <title>t</title><link>https://feed.example</link><description>d</description>
              <item>
                <title>Precise</title><link>https://www.news.example/a</link>
                <pubDate>Fri, 11 Dec 2026 09:30:00 GMT</pubDate>
              </item>
              <item>
                <title>Day only</title><link>https://news.example/b</link>
                <pubDate>Thu, 10 Dec 2026 00:00:00 GMT</pubDate>
              </item>
            </channel></rss>"#;
        let items = rss_source()
            .parse_bytes(rss.as_bytes(), DateTime::<Utc>::UNIX_EPOCH, 10)
            .expect("RSS 合法");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].time_quality, TimeQuality::PreciselyPublished);
        assert_eq!(
            items[0]
                .publisher
                .as_ref()
                .map(|publisher| publisher.as_str()),
            Some("news.example")
        );
        assert_eq!(items[1].time_quality, TimeQuality::DayOnly);
    }
}
