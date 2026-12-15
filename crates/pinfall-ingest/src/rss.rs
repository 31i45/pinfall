//! RSS / Atom 适配器：`ureq` 取回，`feed-rs` 解析，输出原始条目。
//!
//! 只做「取回 + 抽取字段」，URL 规范化与去重由 [`crate::collector::Collector`] 统一处理，
//! 保证两类来源（RSS、GDELT）走同一条质量闸门。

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
        let fetched_at = Utc::now();
        let mut items = Vec::new();
        for (index, entry) in feed.entries.into_iter().enumerate() {
            if items.len() >= limit {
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
