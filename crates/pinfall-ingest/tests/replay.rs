//! 离线回放验收：全部默认测试只读 `fixtures/ingest/` 里录制的真实响应，不碰网络。
//!
//! 手工联网验收（默认忽略）：
//!
//! ```powershell
//! $env:PINFELL_LIVE = "1"
//! cargo test -p pinfall-ingest -- --ignored
//! ```

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use pinfall_ingest::{
    Collector, GdeltGkgSource, IngestConfig, RssSource, StaticTransport, Transport, canonicalize,
    normalize_item,
};
use pinfall_types::{Lang, SourceId, TimeQuality};

fn fixture(relative: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ingest")
        .join(relative);
    std::fs::read(&path).unwrap_or_else(|err| panic!("读取夹具 {} 失败：{err}", path.display()))
}

fn fixed(instant: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(instant)
        .expect("合法时间")
        .with_timezone(&Utc)
}

fn rss_source(id: &str, url: &str, transport: Arc<dyn Transport>) -> RssSource {
    RssSource::new(
        SourceId::new(id).expect("合法来源标识"),
        url::Url::parse(url).expect("合法地址"),
        Some(Lang::Zh),
        transport,
    )
}

#[test]
fn rss_fixture_keeps_titles_links_and_language_hint() {
    let url = "https://www.people.com.cn/rss/world.xml";
    let transport: Arc<dyn Transport> =
        Arc::new(StaticTransport::new().insert(url, fixture("rss/people-world.xml")));
    let source = rss_source("people.world", url, transport);

    let items = source
        .fetch_raw(fixed("2020-01-01T00:00:00Z"), 50)
        .expect("回放解析成功");
    assert_eq!(items.len(), 4, "夹具含 4 条 item");

    let first = &items[0];
    assert_eq!(first.title, "欧洲央行宣布下调欧元区关键利率");
    assert_eq!(
        first.url,
        "http://world.people.com.cn/n1/2025/0605/c1002-40494895.html"
    );
    assert_eq!(first.source.as_str(), "people.world");
    assert_eq!(first.lang_hint, Some(Lang::Zh));
    assert!(
        first
            .summary
            .as_deref()
            .is_some_and(|text| text.contains("新华社快讯")),
        "摘要应保留原文：{:?}",
        first.summary
    );
    // 该源 `pubDate` 只有日期，`feed-rs` 归一到当日 00:00Z；我们既不用抓取时间冒充，
    // 也不会臆造更精确的时刻。
    assert_eq!(
        first.published_at.expect("源给了日期").to_rfc3339(),
        "2025-06-05T00:00:00+00:00"
    );
}

#[test]
fn rss_item_normalizes_into_contract_document() {
    let url = "https://www.people.com.cn/rss/world.xml";
    let transport: Arc<dyn Transport> =
        Arc::new(StaticTransport::new().insert(url, fixture("rss/people-world.xml")));
    let source = rss_source("people.world", url, transport);
    let items = source
        .fetch_raw(fixed("2020-01-01T00:00:00Z"), 1)
        .expect("回放解析成功");
    let doc = normalize_item(items.into_iter().next().expect("至少一条"), None).expect("可规范化");

    assert_eq!(doc.lang, Lang::Zh);
    assert_eq!(
        doc.canonical_url,
        canonicalize(&doc.canonical_url, None).expect("幂等")
    );
    assert!(!doc.title.contains('<'), "标题不应残留标签：{}", doc.title);
    let summary = doc.summary.expect("有摘要");
    assert!(!summary.contains('<'), "摘要不应残留标签：{summary}");
    assert!(!summary.contains("&nbsp;"), "摘要不应残留实体：{summary}");
}

#[test]
fn atom_fixture_keeps_utc_published_time() {
    let url = "https://www.ruanyifeng.com/blog/atom.xml";
    let transport: Arc<dyn Transport> =
        Arc::new(StaticTransport::new().insert(url, fixture("atom/ruanyifeng-atom.xml")));
    let source = RssSource::new(
        SourceId::new("ruanyifeng.blog").expect("合法"),
        url::Url::parse(url).expect("合法"),
        Some(Lang::Zh),
        transport,
    );

    let items = source
        .fetch_raw(fixed("2020-01-01T00:00:00Z"), 50)
        .expect("回放解析成功");
    assert_eq!(items.len(), 3, "夹具含 3 条 entry");
    assert_eq!(
        items[0]
            .published_at
            .expect("Atom 有 published")
            .to_rfc3339(),
        "2026-12-10T23:55:00+00:00"
    );
    assert!(
        items[0].title.contains("科技爱好者周刊"),
        "{}",
        items[0].title
    );
    assert!(items[0].url.starts_with("http://www.ruanyifeng.com/blog/"));
}

#[test]
fn gdelt_fixture_yields_real_titles_and_geo_hints() {
    let url = "https://data.example/gdeltv2/20261211090000.gkg.csv";
    let transport: Arc<dyn Transport> =
        Arc::new(StaticTransport::new().insert(url, fixture("gdelt/20261211090000.gkg.csv")));
    let source = GdeltGkgSource::new(
        SourceId::new("gdelt.gkg").expect("合法"),
        url::Url::parse(url).expect("合法"),
        transport,
    );

    let since = fixed("2026-12-11T00:00:00Z");
    let batch = source.fetch_batch(since, 10).expect("回放解析成功");
    // 夹具 6 条里有 1 条的精确发布时间是 12-10，按 published_at 归属被 since 过滤。
    assert_eq!(batch.items.len(), 5, "夹具含 6 条记录，1 条早于 since");
    assert_eq!(batch.skips.no_title, 0, "夹具中每条都有 PAGE_TITLE");

    for item in &batch.items {
        assert!(!item.title.trim().is_empty());
        assert!(
            item.title.starts_with(|c: char| c.is_alphanumeric()),
            "{}",
            item.title
        );
        assert!(
            item.published_at.is_some_and(|at| at >= since),
            "{} 的时间早于 since",
            item.title
        );
        assert!(
            item.publisher
                .as_ref()
                .is_some_and(|publisher| !publisher.as_str().is_empty()),
            "第 3 列 SourceCommonName 非空"
        );
    }
    // 无精确时间的记录回退批次时间；有精确时间的记录标记 PreciselyPublished。
    assert_eq!(batch.items[0].time_quality, TimeQuality::BatchOnly);
    assert_eq!(
        batch.items[0]
            .published_at
            .expect("有批次时间")
            .to_rfc3339(),
        "2026-12-11T09:00:00+00:00"
    );
    assert_eq!(batch.items[1].time_quality, TimeQuality::PreciselyPublished);
    assert_eq!(
        batch.items[1]
            .published_at
            .expect("有精确时间")
            .to_rfc3339(),
        "2026-12-11T13:42:00+00:00"
    );

    let with_geo: Vec<_> = batch
        .items
        .iter()
        .filter(|item| !item.geo_hints.is_empty())
        .collect();
    assert!(
        with_geo.len() >= 2,
        "过滤后至少 2 条记录带 V2Locations，实际 {}",
        with_geo.len()
    );
    let hint = &with_geo[0].geo_hints[0];
    assert!(!hint.name.trim().is_empty());
    assert!((-90.0..=90.0).contains(&hint.lat) && (-180.0..=180.0).contains(&hint.lon));
    assert!(
        hint.feature.is_some(),
        "未知 LocationType 不应出现在真实数据首位"
    );
}

#[test]
fn gdelt_zip_export_is_decompressed_before_parsing() {
    let csv = fixture("gdelt/20261211090000.gkg.csv");
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(
            "20261211090000.gkg.csv",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("开始写 zip 条目");
    writer.write_all(&csv).expect("写入 zip 条目");
    let archive = writer.finish().expect("完成 zip").into_inner();

    let url = "https://data.example/gdeltv2/20261211090000.gkg.csv.zip";
    let transport: Arc<dyn Transport> = Arc::new(StaticTransport::new().insert(url, archive));
    let source = GdeltGkgSource::new(
        SourceId::new("gdelt.gkg").expect("合法"),
        url::Url::parse(url).expect("合法"),
        transport,
    );

    let batch = source
        .fetch_batch(fixed("2026-12-11T00:00:00Z"), 10)
        .expect("zip 解析成功");
    assert_eq!(
        batch.items.len(),
        5,
        "与 csv 路径一致，按 published_at 过滤"
    );
}

#[test]
fn collector_runs_both_adapters_and_is_deterministic() {
    let rss_url = "https://replay.example/world.xml";
    let gkg_url = "https://replay.example/gdeltv2/lastupdate.txt";
    let listing = "100 aaa http://replay.example/gdeltv2/20261211090000.export.CSV.zip\n\
                   100 bbb http://replay.example/gdeltv2/20261211090000.gkg.csv.zip\n";

    let build_transport = || -> Arc<dyn Transport> {
        Arc::new(
            StaticTransport::new()
                .insert(rss_url, fixture("rss/people-world.xml"))
                .insert(gkg_url, listing)
                .insert(
                    "https://replay.example/gdeltv2/20261211090000.gkg.csv.zip",
                    fixture("gdelt/20261211090000.gkg.csv"),
                ),
        )
    };

    let config = IngestConfig::from_json(&format!(
        r#"{{
          "version": 1,
          "user_agent": "Pinfall/0.1 (replay)",
          "sources": [
            {{"kind": "rss", "id": "people.world", "url": "{rss_url}", "lang_hint": "zh"}},
            {{"kind": "gdelt_gkg", "id": "gdelt.gkg", "url": "{gkg_url}"}}
          ]
        }}"#
    ))
    .expect("合法配置");

    let run = |since: DateTime<Utc>| {
        let collector = Collector::from_config(&config, build_transport()).expect("可装配");
        collector.collect(since).expect("回放无错误")
    };

    let since = fixed("2020-01-01T00:00:00Z");
    let first = run(since);
    assert_eq!(first.stats.len(), 2);
    assert_eq!(first.stats[0].kept, 4, "RSS 夹具 4 条全部保留");
    assert_eq!(first.stats[1].kept, 6, "GKG 夹具 6 条全部保留");
    assert!(first.stats.iter().all(|stats| stats.rejected.is_empty()));
    assert_eq!(
        first.stats[0].kept + first.stats[1].kept,
        first.docs.len(),
        "统计与文档数必须自洽"
    );
    assert_eq!(first.docs.len(), 10);

    let second = run(since);
    let ids = |collected: &pinfall_ingest::Collected| {
        collected
            .docs
            .iter()
            .map(|doc| doc.id.to_hex())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&first), ids(&second), "同一输入必须同序同结果");
}

#[test]
fn missing_replay_route_fails_loudly() {
    let config = IngestConfig::from_json(
        r#"{"version":1,"user_agent":"Pinfall/0.1 (replay)","sources":[
            {"kind":"rss","id":"a.rss","url":"https://replay.example/missing.xml"}]}"#,
    )
    .expect("合法配置");
    let transport: Arc<dyn Transport> = Arc::new(StaticTransport::new());
    let collector = Collector::from_config(&config, transport).expect("可装配");
    let err = collector
        .collect(fixed("2026-01-01T00:00:00Z"))
        .expect_err("缺夹具必须报错");
    assert!(err.to_string().contains("missing.xml"), "{err}");
}

#[test]
fn example_config_file_is_valid() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ingest/sources.example.json");
    let config = IngestConfig::load(&path).expect("示例配置必须合法");
    assert_eq!(config.version, 1);
    assert!(config.enabled_sources().count() >= 6);
}

#[test]
#[ignore = "手动联网验收：PINFELL_LIVE=1 cargo test -p pinfall-ingest -- --ignored"]
fn live_rss_fetch_reaches_public_feed() {
    if std::env::var("PINFELL_LIVE").as_deref() != Ok("1") {
        eprintln!("跳过：未设置 PINFELL_LIVE=1");
        return;
    }
    let transport: Arc<dyn Transport> = Arc::new(
        pinfall_ingest::UreqTransport::new(
            "Pinfall/0.1 (contact: maintainer@pinfall.tools)",
            Duration::from_secs(20),
            true,
        )
        .expect("可构造传输"),
    );
    let source = rss_source(
        "people.world",
        "https://www.people.com.cn/rss/world.xml",
        transport,
    );
    let items = source
        .fetch_raw(Utc::now() - chrono::Duration::days(3650), 10)
        .expect("联网拉取成功");
    assert!(!items.is_empty(), "公开订阅源应至少返回一条");
}

#[test]
#[ignore = "手动联网验收：PINFELL_LIVE=1 cargo test -p pinfall-ingest -- --ignored"]
fn live_gdelt_lastupdate_fetch() {
    if std::env::var("PINFELL_LIVE").as_deref() != Ok("1") {
        eprintln!("跳过：未设置 PINFELL_LIVE=1");
        return;
    }
    let transport: Arc<dyn Transport> = Arc::new(
        pinfall_ingest::UreqTransport::new(
            "Pinfall/0.1 (contact: maintainer@pinfall.tools)",
            Duration::from_secs(60),
            true,
        )
        .expect("可构造传输"),
    );
    let source = GdeltGkgSource::new(
        SourceId::new("gdelt.gkg").expect("合法"),
        url::Url::parse("https://data.gdeltproject.org/gdeltv2/lastupdate.txt").expect("合法"),
        transport,
    );
    let batch = source
        .fetch_batch(Utc::now() - chrono::Duration::days(1), 5)
        .expect("联网拉取成功");
    assert!(!batch.items.is_empty(), "最新批次应至少解析出一条");
}

/// M6.5：法/德/西三源的最小回放夹具。
///
/// 夹具是**手工构造**的：2026-12-15 本沙箱对三个域名的 TLS 握手被对端中断，
/// 拿不到真实响应（详见 `docs/sources.md` §8）。这里验证的是「来源语言提示 →
/// `RawItem.lang_hint` → `NormalizedDocument.lang`」这条链路，不冒充真实抓取。
#[test]
fn european_language_fixtures_keep_their_lang_hint() {
    let cases = [
        (
            "lemonde.world",
            "https://www.lemonde.fr/rss/une.xml",
            "rss/lemonde-une.xml",
            Lang::Fr,
            "Le Sénat adopte le budget",
        ),
        (
            "tagesschau.de",
            "https://www.tagesschau.de/index~rss2.xml",
            "rss/tagesschau-index.xml",
            Lang::De,
            "Der Bundestag beschließt den Haushalt",
        ),
        (
            "elpais.world",
            "https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada",
            "rss/elpais-portada.xml",
            Lang::Es,
            "El Congreso aprueba el presupuesto",
        ),
    ];

    for (id, url, path, lang, title_prefix) in cases {
        let transport: Arc<dyn Transport> =
            Arc::new(StaticTransport::new().insert(url, fixture(path)));
        let source = RssSource::new(
            SourceId::new(id).expect("合法来源标识"),
            url::Url::parse(url).expect("合法地址"),
            Some(lang),
            transport,
        );
        let items = source
            .fetch_raw(fixed("2020-01-01T00:00:00Z"), 50)
            .expect("回放解析成功");
        assert_eq!(items.len(), 2, "{id} 夹具含 2 条 item");
        assert_eq!(items[0].lang_hint, Some(lang), "{id} 的语言提示不得丢失");
        assert!(
            items[0].title.starts_with(title_prefix),
            "{id} 标题不符：{}",
            items[0].title
        );
        assert!(items[0].published_at.is_some(), "{id} 的 pubDate 应被解析");

        let doc =
            normalize_item(items.into_iter().next().expect("至少一条"), None).expect("可规范化");
        assert_eq!(doc.lang, lang, "{id} 规范化后语言不得退回英文");
    }
}
