//! GDELT 2.1 GKG 导出适配器：从 15 分钟批次里抽标题、时间与地理线索。
//!
//! 字段取舍（与计划里的 GKG 说明一致，细节见 `docs/sources.md`）：
//! - 标题：GKG 主表没有标题列，但绝大多数记录在 `V2ExtrasXML` 里带 `<PAGE_TITLE>`；
//!   缺失即丢弃该条，**绝不用 THEMES / V2Persons 拼一个假标题**。
//! - 摘要：GKG 无摘要字段，保持 `None`。
//! - 地理线索：`V2Locations` 直接落进 `geo_hints`，只作为锚定参考，不在本层做锚定。
//! - `V2Persons` / `THEMES` / `V2Tone`：契约层 `RawItem` 没有对应字段，本层不解析、
//!   不臆造映射。

use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use pinfall_types::{
    CountryCode, GeoHint, PublisherId, RawItem, Source, SourceId, TimeQuality, Window,
};

use crate::error::{IngestError, Result};
use crate::html::{decode_entities, html_to_text};
use crate::transport::Transport;

/// GKG 2.1 每行的列数。
const GKG_COLUMNS: usize = 27;
/// GKG 日期格式。
const GKG_DATE_FORMAT: &str = "%Y%m%d%H%M%S";
/// GKG 批次间隔（分钟）。
const GKG_BATCH_INTERVAL_MINUTES: i64 = 15;
/// 404 时向前回退的批次数：8 × 15 分钟，覆盖最近两小时。
const GKG_FALLBACK_BATCHES: i64 = 8;

/// 被丢弃的记录计数，用于显式呈现数据损耗，而不是静默忽略。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GkgSkips {
    /// 列数不足 27。
    pub short_record: usize,
    /// `DATE` 列无法解析。
    pub bad_date: usize,
    /// 记录早于 `since`。
    pub too_old: usize,
    /// 没有 `<PAGE_TITLE>`。
    pub no_title: usize,
    /// `DocumentIdentifier` 为空。
    pub no_url: usize,
}

/// 一次解析的产物。
#[derive(Debug, Default)]
pub struct GkgBatch {
    /// 有效原始条目，按文件顺序。
    pub items: Vec<RawItem>,
    /// 丢弃计数。
    pub skips: GkgSkips,
}

/// GDELT GKG 导出源（`.gkg.csv` 或 `.gkg.csv.zip`）。
pub struct GdeltGkgSource {
    id: SourceId,
    url: url::Url,
    transport: Arc<dyn Transport>,
}

impl GdeltGkgSource {
    /// 构造 GKG 源。
    pub fn new(id: SourceId, url: url::Url, transport: Arc<dyn Transport>) -> Self {
        Self { id, url, transport }
    }

    /// 导出文件地址。
    pub fn export_url(&self) -> &str {
        self.url.as_str()
    }

    /// 拉取并解析，返回结构化错误。
    ///
    /// 若配置给的是 GDELT 的 `lastupdate.txt` 清单，会先读出最新一条
    /// `.gkg.csv.zip` 再抓取；仅 404 时依次尝试前 8 个 15 分钟批次（共 9 个候选）。
    pub fn fetch_batch(&self, since: DateTime<Utc>, limit: usize) -> Result<GkgBatch> {
        if limit == 0 {
            return Ok(GkgBatch::default());
        }
        let mut candidates = self.resolve_export_urls()?.into_iter();
        let mut export_url = candidates
            .next()
            .expect("resolve_export_urls 至少返回一个候选地址");
        loop {
            match self.transport.get(&export_url) {
                Ok(raw) => return self.parse_export(&raw, since, limit),
                Err(err @ IngestError::HttpStatus { status: 404, .. }) => {
                    let Some(next_url) = candidates.next() else {
                        return Err(err);
                    };
                    tracing::warn!(
                        unavailable_url = %export_url,
                        next_url = %next_url,
                        "GDELT GKG 批次返回 404，尝试前一个批次"
                    );
                    export_url = next_url;
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn resolve_export_urls(&self) -> Result<Vec<String>> {
        if !self.url.path().ends_with("lastupdate.txt") {
            return Ok(vec![self.url.to_string()]);
        }
        let latest = self.resolve_latest_export()?;
        let timestamp = latest_batch_timestamp(&latest)?;
        (0..=GKG_FALLBACK_BATCHES)
            .map(|batch| {
                let previous = timestamp - Duration::minutes(batch * GKG_BATCH_INTERVAL_MINUTES);
                latest
                    .join(&previous.format("%Y%m%d%H%M%S.gkg.csv.zip").to_string())
                    .map(|url| url.to_string())
                    .map_err(|_| IngestError::InvalidUrl {
                        raw: latest.to_string(),
                        reason: "无法生成 GKG 回退地址",
                    })
            })
            .collect()
    }

    fn resolve_latest_export(&self) -> Result<url::Url> {
        let listing = self.transport.get(self.url.as_str())?;
        let text = String::from_utf8(listing)
            .map_err(|_| IngestError::Gkg("lastupdate.txt 不是 UTF-8 文本".to_owned()))?;
        let entry = text
            .split_whitespace()
            .find(|token| token.ends_with(".gkg.csv.zip"))
            .ok_or_else(|| {
                IngestError::Gkg("lastupdate.txt 中没有 .gkg.csv.zip 条目".to_owned())
            })?;
        let mut resolved = self.url.join(entry).map_err(|_| IngestError::InvalidUrl {
            raw: entry.to_owned(),
            reason: "无法解析 GKG 导出地址",
        })?;
        if resolved.scheme() == "http" && resolved.host_str() == self.url.host_str() {
            resolved
                .set_scheme("https")
                .map_err(|_| IngestError::InvalidUrl {
                    raw: resolved.to_string(),
                    reason: "无法把同主机 GKG 清单地址升级为 HTTPS",
                })?;
        }
        if resolved.scheme() != "https" {
            return Err(IngestError::InvalidUrl {
                raw: resolved.to_string(),
                reason: "GKG 清单只允许 HTTPS 导出地址",
            });
        }
        Ok(resolved)
    }

    fn fetch_window_items(&self, window: &Window, limit: usize) -> Result<Vec<RawItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if !self.url.path().ends_with("lastupdate.txt") {
            let batch = self.fetch_batch(window.start_utc, usize::MAX)?;
            return Ok(filter_window_items(batch.items, window, limit));
        }

        let latest = self.resolve_latest_export()?;
        let latest_timestamp = latest_batch_timestamp(&latest)?;
        let first = batch_floor(window.start_utc);
        let last = batch_floor(window.end_utc - Duration::nanoseconds(1));
        if latest_timestamp < last {
            return Err(IngestError::Gkg(format!(
                "lastupdate.txt 清单最新批次 {} 早于窗口所需批次 {}",
                latest_timestamp.format(GKG_DATE_FORMAT),
                last.format(GKG_DATE_FORMAT)
            )));
        }

        let mut items = Vec::new();
        let mut timestamp = first;
        loop {
            let filename = timestamp.format("%Y%m%d%H%M%S.gkg.csv.zip").to_string();
            let export_url = latest
                .join(&filename)
                .map_err(|_| IngestError::InvalidUrl {
                    raw: filename.clone(),
                    reason: "无法生成 GKG 窗口批次地址",
                })?;
            let raw = self.transport.get(export_url.as_str())?;
            let batch = self.parse_export(&raw, window.start_utc, usize::MAX)?;
            let remaining = limit - items.len();
            items.extend(filter_window_items(batch.items, window, remaining));

            if timestamp == last {
                break;
            }
            timestamp += Duration::minutes(GKG_BATCH_INTERVAL_MINUTES);
        }
        Ok(items)
    }

    /// 解析已取回的响应体：自动识别 zip 与裸 CSV。
    pub fn parse_export(&self, raw: &[u8], since: DateTime<Utc>, limit: usize) -> Result<GkgBatch> {
        if raw.starts_with(b"PK\x03\x04") {
            let csv = unzip_single_csv(raw)?;
            self.parse_csv(&csv, since, limit)
        } else {
            self.parse_csv(raw, since, limit)
        }
    }

    /// 解析制表符分隔的 GKG CSV。
    ///
    /// GDELT 导出里偶尔混入非 UTF-8 字节；整批拒绝会丢掉同一批次里所有正常记录。
    /// 这里先做 lossy 转换，保留记录结构，把坏字节替换成 U+FFFD，再由字段级规则
    /// 决定是否跳过（例如没有标题或 URL 的记录）。
    pub fn parse_csv(&self, bytes: &[u8], since: DateTime<Utc>, limit: usize) -> Result<GkgBatch> {
        let fetched_at = Utc::now();
        let mut batch = GkgBatch::default();
        let text = String::from_utf8_lossy(bytes);
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(b'\t')
            .has_headers(false)
            .flexible(true)
            .from_reader(text.as_bytes());

        for record in reader.records() {
            if batch.items.len() >= limit {
                break;
            }
            let record = record.map_err(|err| IngestError::Csv(err.to_string()))?;
            if record.len() < GKG_COLUMNS {
                batch.skips.short_record += 1;
                continue;
            }
            let Some(batch_at) = parse_gkg_date(record.get(1).unwrap_or_default()) else {
                batch.skips.bad_date += 1;
                continue;
            };
            let extras = record.get(26).unwrap_or_default();
            // 优先使用页面级精确发布时间；缺失时回退 GDELT 批次时间并标记 BatchOnly。
            let (published_at, time_quality) = match extract_precise_timestamp(extras) {
                Some(precise) => (precise, TimeQuality::PreciselyPublished),
                None => (batch_at, TimeQuality::BatchOnly),
            };
            if published_at < since {
                batch.skips.too_old += 1;
                continue;
            }
            let Some(title) = extract_page_title(extras) else {
                batch.skips.no_title += 1;
                continue;
            };
            let url_field = record.get(4).unwrap_or_default().trim();
            if url_field.is_empty() {
                batch.skips.no_url += 1;
                continue;
            }
            // 第 3 列 SourceCommonName；为空时由规范化阶段回退 URL host。
            let publisher = PublisherId::new(record.get(3).unwrap_or_default().trim()).ok();

            batch.items.push(RawItem {
                source: self.id.clone(),
                publisher,
                url: url_field.to_owned(),
                title,
                summary: None,
                published_at: Some(published_at),
                time_quality,
                lang_hint: None,
                fetched_at,
                geo_hints: parse_v2_locations(record.get(10).unwrap_or_default()),
            });
        }

        Ok(batch)
    }
}

impl Source for GdeltGkgSource {
    fn id(&self) -> SourceId {
        self.id.clone()
    }

    fn fetch(&self, since: DateTime<Utc>, limit: usize) -> pinfall_types::Result<Vec<RawItem>> {
        self.fetch_batch(since, limit)
            .map(|batch| batch.items)
            .map_err(|err| err.to_contract_error())
    }

    fn fetch_window(&self, window: &Window, limit: usize) -> pinfall_types::Result<Vec<RawItem>> {
        self.fetch_window_items(window, limit)
            .map_err(|err| err.to_contract_error())
    }
}

fn filter_window_items(items: Vec<RawItem>, window: &Window, limit: usize) -> Vec<RawItem> {
    items
        .into_iter()
        .filter(|item| item.published_at.is_none_or(|at| window.contains(at)))
        .take(limit)
        .collect()
}

fn batch_floor(at: DateTime<Utc>) -> DateTime<Utc> {
    let interval_seconds = GKG_BATCH_INTERVAL_MINUTES * 60;
    let timestamp = at.timestamp().div_euclid(interval_seconds) * interval_seconds;
    DateTime::from_timestamp(timestamp, 0).expect("15 分钟批次边界必须是有效 UTC 时间")
}

fn parse_gkg_date(raw: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(raw.trim(), GKG_DATE_FORMAT)
        .ok()
        .map(|naive| naive.and_utc())
}

fn latest_batch_timestamp(url: &url::Url) -> Result<DateTime<Utc>> {
    let filename = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or_default();
    let timestamp = filename
        .strip_suffix(".gkg.csv.zip")
        .filter(|timestamp| {
            timestamp.len() == 14 && timestamp.bytes().all(|byte| byte.is_ascii_digit())
        })
        .ok_or_else(|| {
            IngestError::Gkg(format!(
                "GKG 批次文件名无效：{filename}，应为 YYYYMMDDHHMMSS.gkg.csv.zip"
            ))
        })?;
    NaiveDateTime::parse_from_str(timestamp, GKG_DATE_FORMAT)
        .map(|naive| Utc.from_utc_datetime(&naive))
        .map_err(|_| {
            IngestError::Gkg(format!(
                "GKG 批次文件名包含无效 UTC 时间：{filename}，应为 YYYYMMDDHHMMSS.gkg.csv.zip"
            ))
        })
}

/// 从 `V2ExtrasXML` 抽取 `<PAGE_PRECISEPUBTIMESTAMP>`；没有就返回 `None`。
fn extract_precise_timestamp(extras: &str) -> Option<DateTime<Utc>> {
    const OPEN: &str = "<PAGE_PRECISEPUBTIMESTAMP>";
    const CLOSE: &str = "</PAGE_PRECISEPUBTIMESTAMP>";
    let start = extras.find(OPEN)? + OPEN.len();
    let rest = &extras[start..];
    let end = rest.find(CLOSE)?;
    parse_gkg_date(rest[..end].trim())
}

/// 从 `V2ExtrasXML` 抽取 `<PAGE_TITLE>`；没有就返回 `None`。
fn extract_page_title(extras: &str) -> Option<String> {
    const OPEN: &str = "<PAGE_TITLE>";
    const CLOSE: &str = "</PAGE_TITLE>";
    let start = extras.find(OPEN)? + OPEN.len();
    let rest = &extras[start..];
    let end = rest.find(CLOSE)?;
    let title = html_to_text(&decode_entities(&rest[..end]));
    if title.is_empty() { None } else { Some(title) }
}

/// 解析 `V2Locations`：
/// `类型#全名#国家码#ADM1#ADM2#纬度#经度#FeatureID#字符偏移`（GKG 2.1 为 9 段，
/// 早期导出可能出现 8 段，两种都接受）。
fn parse_v2_locations(field: &str) -> Vec<GeoHint> {
    field
        .split(';')
        .filter(|entry| !entry.trim().is_empty())
        .filter_map(parse_location)
        .collect()
}

fn parse_location(entry: &str) -> Option<GeoHint> {
    let parts: Vec<&str> = entry.split('#').collect();
    if parts.len() < 8 {
        return None;
    }
    let (name, lat, lon) = if parts.len() >= 9 {
        (parts[1], parts[5], parts[6])
    } else {
        (parts[1], parts[4], parts[5])
    };
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let lat: f32 = lat.trim().parse().ok()?;
    let lon: f32 = lon.trim().parse().ok()?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(GeoHint {
        name: name.to_owned(),
        lat,
        lon,
        feature: location_feature(parts[0]).map(str::to_owned),
        country: fips_country(parts[2]),
    })
}

/// GDELT 的 `V2Locations` 第 3 段是 **FIPS 10-4** 国家码（夹具里出现 `JA`/`KS`/`CH`），
/// 不是 ISO 3166-1。这里只做一张显式的“与 ISO 不同”的最小映射表：
/// 表内命中即返回 ISO2；表外码返回 `None`，**不猜测**（例如 `ZZ`、`USA`）。
fn fips_country(code: &str) -> Option<CountryCode> {
    let iso = match code.trim() {
        // 与 ISO2 相同、可直接确认的常见码（含夹具用到的 US/TW/IR）。
        "US" | "TW" | "IR" | "GB" | "FR" | "IT" | "DE" | "CA" | "MX" | "BR" | "AR" | "PE"
        | "CO" | "VE" | "EC" | "UY" | "CU" | "JM" | "GT" | "AF" | "PK" | "NP" | "BT" | "TH"
        | "LA" | "MY" | "ID" | "NZ" | "FJ" | "SA" | "QA" | "JO" | "EG" | "LY" | "KE" | "ET"
        | "SO" | "AO" | "MZ" | "TZ" | "UG" | "GH" | "KZ" | "UZ" | "PL" | "RO" | "HU" | "GR"
        | "NL" | "NO" | "FI" | "BE" | "AT" => code.trim(),
        "UK" => "GB",
        "GM" => "DE",
        "JA" => "JP",
        "KS" => "KR",
        "KN" => "KP",
        "CH" => "CN",
        "BM" => "MM",
        "VM" => "VN",
        "CB" => "KH",
        "RP" => "PH",
        "SN" => "SG",
        "CE" => "LK",
        "BG" => "BD",
        "MG" => "MN",
        "AS" => "AU",
        "SZ" => "CH",
        "SW" => "SE",
        "SP" => "ES",
        "PO" => "PT",
        "EI" => "IE",
        "IC" => "IS",
        "DA" => "DK",
        "IS" => "IL",
        "LE" => "LB",
        "TU" => "TR",
        "IZ" => "IQ",
        "YM" => "YE",
        "KU" => "KW",
        "MU" => "OM",
        "SU" => "SD",
        "OD" => "SS",
        "SF" => "ZA",
        "ZI" => "ZW",
        "ZA" => "ZM",
        "TS" => "TN",
        "AG" => "DZ",
        "MO" => "MA",
        "NI" => "NG",
        "HO" => "HN",
        "NU" => "NI",
        "ES" => "SV",
        "PM" => "PA",
        "CS" => "CR",
        "HA" => "HT",
        "DR" => "DO",
        "BL" => "BO",
        "PA" => "PY",
        "CI" => "CL",
        "AU" => "AT",
        "UP" => "UA",
        "BO" => "BY",
        "RS" => "RU",
        "BU" => "BG",
        "EZ" => "CZ",
        "LO" => "SK",
        "RI" => "RS",
        "PP" => "PG",
        "GZ" => "PS",
        "WE" => "PS",
        "AN" => "AN",
        _ => return None,
    };
    CountryCode::new(iso).ok()
}

/// GDELT `LocationType` → 契约层的地名要素类型。
fn location_feature(kind: &str) -> Option<&'static str> {
    match kind.trim() {
        "1" => Some("country"),
        "2" | "5" => Some("state"),
        "3" | "4" => Some("city"),
        _ => None,
    }
}

fn unzip_single_csv(raw: &[u8]) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(raw))
        .map_err(|err| IngestError::Zip(err.to_string()))?;
    let names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok())
        .map(|name| name.into_owned())
        .collect();
    let index = names
        .iter()
        .position(|name| name.to_ascii_lowercase().ends_with(".csv"))
        .ok_or_else(|| IngestError::Zip("压缩包内没有 .csv 条目".to_owned()))?;
    let mut entry = archive
        .by_index(index)
        .map_err(|err| IngestError::Zip(err.to_string()))?;
    let mut out = Vec::with_capacity(entry.size() as usize);
    std::io::copy(&mut entry, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;

    const LISTING_URL: &str = "https://data.example/gdeltv2/lastupdate.txt";
    const LATEST_URL: &str = "https://data.example/gdeltv2/20261211130000.gkg.csv.zip";
    const PREVIOUS_URL: &str = "https://data.example/gdeltv2/20261211124500.gkg.csv.zip";
    const CANDIDATE_URLS: &[&str] = &[
        LATEST_URL,
        PREVIOUS_URL,
        "https://data.example/gdeltv2/20261211123000.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211121500.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211120000.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211114500.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211113000.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211111500.gkg.csv.zip",
        "https://data.example/gdeltv2/20261211110000.gkg.csv.zip",
    ];
    const ONE_HOUR_AGO_BATCH_INDEX: usize = 4;

    #[derive(Default)]
    struct RecordingTransport {
        routes: BTreeMap<String, std::result::Result<Vec<u8>, u16>>,
        requests: Mutex<Vec<String>>,
    }

    impl RecordingTransport {
        fn insert(mut self, url: &str, body: impl Into<Vec<u8>>) -> Self {
            self.routes.insert(url.to_owned(), Ok(body.into()));
            self
        }

        fn insert_status(mut self, url: &str, status: u16) -> Self {
            self.routes.insert(url.to_owned(), Err(status));
            self
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().expect("请求记录锁").clone()
        }
    }

    impl Transport for RecordingTransport {
        fn get(&self, url: &str) -> Result<Vec<u8>> {
            self.requests
                .lock()
                .expect("请求记录锁")
                .push(url.to_owned());
            match self.routes.get(url) {
                Some(Ok(body)) => Ok(body.clone()),
                Some(Err(status)) => Err(IngestError::HttpStatus {
                    url: url.to_owned(),
                    status: *status,
                }),
                None => Err(IngestError::MissingReplay(url.to_owned())),
            }
        }
    }

    fn listed_source(transport: Arc<RecordingTransport>) -> GdeltGkgSource {
        GdeltGkgSource::new(
            SourceId::new("gdelt.gkg").expect("合法"),
            url::Url::parse(LISTING_URL).expect("合法"),
            transport,
        )
    }

    fn since_batch_start() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc)
    }

    fn row(url: &str, title: Option<&str>, locations: &str) -> String {
        row_at(
            url,
            title,
            locations,
            DateTime::parse_from_rfc3339("2026-12-11T09:00:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        )
    }

    fn row_at(url: &str, title: Option<&str>, locations: &str, at: DateTime<Utc>) -> String {
        let extras = match title {
            Some(title) => format!("<PAGE_TITLE>{title}</PAGE_TITLE>"),
            None => String::new(),
        };
        let timestamp = at.format(GKG_DATE_FORMAT).to_string();
        let mut fields: Vec<String> = (0..GKG_COLUMNS).map(|_| String::new()).collect();
        fields[0] = format!("{timestamp}-1");
        fields[1] = timestamp;
        fields[3] = "example.com".to_owned();
        fields[4] = url.to_owned();
        fields[10] = locations.to_owned();
        fields[26] = extras;
        fields.join("\t")
    }

    fn custom_window(start: &str, end: &str) -> Window {
        Window::new(
            DateTime::parse_from_rfc3339(start)
                .expect("合法开始时间")
                .with_timezone(&Utc),
            DateTime::parse_from_rfc3339(end)
                .expect("合法结束时间")
                .with_timezone(&Utc),
            pinfall_types::Granularity::Custom,
        )
        .expect("合法窗口")
    }

    fn source() -> GdeltGkgSource {
        GdeltGkgSource::new(
            SourceId::new("gdelt.gkg").expect("合法"),
            url::Url::parse("https://data.example/gkg.csv").expect("合法"),
            Arc::new(crate::transport::StaticTransport::new()),
        )
    }

    #[test]
    fn parses_title_date_and_geo_hints() {
        let csv = row(
            "https://news.example/a",
            Some("Tokyo quake &amp; aftershock"),
            "3#Tokyo, Japan#JA#40##35.6895#139.6917#JP13119#12;1#Japan#JA#JA##36#138#JA#88",
        );
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), since, 10)
            .expect("解析成功");
        assert_eq!(batch.items.len(), 1);
        let item = &batch.items[0];
        assert_eq!(item.url, "https://news.example/a");
        assert_eq!(item.title, "Tokyo quake & aftershock");
        assert_eq!(
            item.published_at.expect("有时间").to_rfc3339(),
            "2026-12-11T09:00:00+00:00"
        );
        assert_eq!(item.geo_hints.len(), 2);
        assert_eq!(item.geo_hints[0].name, "Tokyo, Japan");
        assert_eq!(item.geo_hints[0].feature.as_deref(), Some("city"));
        assert_eq!(
            item.geo_hints[0].country.as_ref().map(CountryCode::as_str),
            Some("JP"),
            "FIPS 的 JA 必须映射为 ISO 的 JP"
        );
        assert!((item.geo_hints[0].lat - 35.6895).abs() < 1e-6);
        assert_eq!(item.geo_hints[1].feature.as_deref(), Some("country"));
        assert_eq!(
            item.publisher.as_ref().map(|publisher| publisher.as_str()),
            Some("example.com")
        );
        assert_eq!(item.time_quality, TimeQuality::BatchOnly);
        assert_eq!(batch.skips, GkgSkips::default());
    }

    #[test]
    fn fips_country_codes_are_mapped_to_iso_or_dropped() {
        let iso = |code: &str| fips_country(code).map(|value| value.as_str().to_owned());
        // 夹具里实际出现的码。
        assert_eq!(iso("US").as_deref(), Some("US"));
        assert_eq!(iso("TW").as_deref(), Some("TW"));
        assert_eq!(iso("IR").as_deref(), Some("IR"));
        assert_eq!(iso("KS").as_deref(), Some("KR"));
        assert_eq!(iso("CH").as_deref(), Some("CN"));
        // 常见且与 ISO 不同的码。
        assert_eq!(iso("UK").as_deref(), Some("GB"));
        assert_eq!(iso("GM").as_deref(), Some("DE"));
        assert_eq!(iso("JA").as_deref(), Some("JP"));
        assert_eq!(iso("SF").as_deref(), Some("ZA"));
        // 未知码不得猜测。
        assert_eq!(iso("ZZ"), None);
        assert_eq!(iso("USA"), None);
        assert_eq!(iso(""), None);
    }

    fn row_with(url: &str, title: &str, source: &str, precise: Option<&str>) -> String {
        let timestamp = "20261211090000";
        let mut fields: Vec<String> = (0..GKG_COLUMNS).map(|_| String::new()).collect();
        fields[0] = format!("{timestamp}-1");
        fields[1] = timestamp.to_owned();
        fields[3] = source.to_owned();
        fields[4] = url.to_owned();
        let precise = precise
            .map(|value| format!("<PAGE_PRECISEPUBTIMESTAMP>{value}</PAGE_PRECISEPUBTIMESTAMP>"))
            .unwrap_or_default();
        fields[26] = format!("<PAGE_TITLE>{title}</PAGE_TITLE>{precise}");
        fields.join("\t")
    }

    #[test]
    fn precise_timestamp_wins_over_batch_date() {
        let csv = row_with(
            "https://news.example/a",
            "Tokyo quake",
            "news.example",
            Some("20261211085500"),
        );
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), since, 10)
            .expect("解析成功");
        let item = &batch.items[0];
        assert_eq!(
            item.published_at.expect("有时间").to_rfc3339(),
            "2026-12-11T08:55:00+00:00"
        );
        assert_eq!(item.time_quality, TimeQuality::PreciselyPublished);
        assert_eq!(
            item.publisher.as_ref().map(|publisher| publisher.as_str()),
            Some("news.example")
        );
    }

    #[test]
    fn empty_source_common_name_falls_back_to_url_host() {
        let csv = row_with("https://www.fallback.example/a", "Tokyo quake", "", None);
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), since, 10)
            .expect("解析成功");
        assert!(batch.items[0].publisher.is_none());

        let document = crate::normalize_item(batch.items[0].clone(), None).expect("规范化成功");
        assert_eq!(
            document
                .publisher
                .as_ref()
                .map(|publisher| publisher.as_str()),
            Some("fallback.example")
        );
    }

    #[test]
    fn invalid_utf8_does_not_drop_the_whole_batch() {
        let csv = row("https://news.example/a", Some("bad"), "");
        let mut bytes = csv.into_bytes();
        let position = bytes
            .windows(3)
            .position(|window| window == b"bad")
            .expect("测试行包含标题");
        bytes[position] = 0xFF;
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(&bytes, since, 10)
            .expect("坏 UTF-8 不应让整批失败");
        assert_eq!(batch.items.len(), 1);
        assert!(batch.items[0].title.contains('\u{FFFD}'));
    }

    #[test]
    fn drops_records_without_page_title_instead_of_faking_one() {
        let csv = row("https://news.example/a", None, "");
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), since, 10)
            .expect("解析成功");
        assert!(batch.items.is_empty());
        assert_eq!(batch.skips.no_title, 1);
    }

    #[test]
    fn respects_since_and_limit() {
        let old = row("https://news.example/old", Some("旧闻"), "");
        let new = row("https://news.example/new", Some("新闻"), "");
        let csv = format!("{old}\n{new}\n");
        let since = DateTime::parse_from_rfc3339("2026-12-11T09:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), since, 10)
            .expect("解析成功");
        // 两行同为 09:00:00，均不早于 since，因此都保留。
        assert_eq!(batch.items.len(), 2);

        let limited = source()
            .parse_csv(csv.as_bytes(), since, 1)
            .expect("解析成功");
        assert_eq!(limited.items.len(), 1);

        let future = DateTime::parse_from_rfc3339("2026-12-11T09:00:01Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source()
            .parse_csv(csv.as_bytes(), future, 10)
            .expect("解析成功");
        assert!(batch.items.is_empty());
        assert_eq!(batch.skips.too_old, 2);
    }

    #[test]
    fn rejects_short_records() {
        let batch = source()
            .parse_csv(b"a\tb\tc\n", Utc::now(), 10)
            .expect("解析成功");
        assert!(batch.items.is_empty());
        assert_eq!(batch.skips.short_record, 1);
    }

    #[test]
    fn tolerates_eight_field_locations() {
        let hint = parse_v2_locations("1#Japan#JA#JA#36#138#JA#88");
        assert_eq!(hint.len(), 1);
        assert!((hint[0].lat - 36.0).abs() < 1e-6);
        assert!((hint[0].lon - 138.0).abs() < 1e-6);
    }

    #[test]
    fn resolves_latest_export_from_lastupdate_listing() {
        let csv = row("https://news.example/a", Some("新闻"), "");
        let listing = "100 aaa http://data.example/gdeltv2/20261211090000.export.CSV.zip\n\
                       100 bbb http://data.example/gdeltv2/20261211090000.gkg.csv.zip\n";
        let transport = Arc::new(
            crate::transport::StaticTransport::new()
                .insert("https://data.example/gdeltv2/lastupdate.txt", listing)
                .insert(
                    "https://data.example/gdeltv2/20261211090000.gkg.csv.zip",
                    csv.into_bytes(),
                ),
        );
        let source = GdeltGkgSource::new(
            SourceId::new("gdelt.gkg").expect("合法"),
            url::Url::parse("https://data.example/gdeltv2/lastupdate.txt").expect("合法"),
            transport,
        );
        let since = DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
            .expect("合法时间")
            .with_timezone(&Utc);
        let batch = source.fetch_batch(since, 10).expect("解析成功");
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].url, "https://news.example/a");
    }

    #[test]
    fn latest_404_falls_back_only_to_previous_batch() {
        let listing = "100 hash 20261211130000.gkg.csv.zip\n";
        let csv = row("https://news.example/previous", Some("前一批次"), "");
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, listing)
                .insert_status(LATEST_URL, 404)
                .insert(PREVIOUS_URL, csv),
        );
        let source = listed_source(transport.clone());

        let batch = source
            .fetch_batch(since_batch_start(), 10)
            .expect("前一批次应解析成功");
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].url, "https://news.example/previous");
        assert_eq!(
            transport.requests(),
            [LISTING_URL, LATEST_URL, PREVIOUS_URL].map(str::to_owned)
        );
    }

    #[test]
    fn all_nine_batch_404s_return_the_last_error() {
        let mut transport = RecordingTransport::default()
            .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n");
        for &url in CANDIDATE_URLS {
            transport = transport.insert_status(url, 404);
        }
        let transport = Arc::new(transport);
        let source = listed_source(transport.clone());

        let err = source
            .fetch_batch(since_batch_start(), 10)
            .expect_err("九个候选都不可用必须报错");
        match err {
            IngestError::HttpStatus { url, status } => {
                assert_eq!(url, *CANDIDATE_URLS.last().expect("九个候选"));
                assert_eq!(status, 404);
            }
            other => panic!("应返回最后一个 404，实际为 {other}"),
        }
        let expected = std::iter::once(LISTING_URL)
            .chain(CANDIDATE_URLS.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(transport.requests(), expected);
    }

    #[test]
    fn fourth_previous_batch_succeeds_after_one_hour_delay() {
        let mut transport = RecordingTransport::default()
            .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n");
        for &url in &CANDIDATE_URLS[..ONE_HOUR_AGO_BATCH_INDEX] {
            transport = transport.insert_status(url, 404);
        }
        let csv = row("https://news.example/one-hour-ago", Some("延迟一小时"), "");
        let transport = Arc::new(transport.insert(CANDIDATE_URLS[ONE_HOUR_AGO_BATCH_INDEX], csv));
        let source = listed_source(transport.clone());

        let batch = source
            .fetch_batch(since_batch_start(), 10)
            .expect("第 4 个前序批次应解析成功");
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].url, "https://news.example/one-hour-ago");
        let expected = std::iter::once(LISTING_URL)
            .chain(CANDIDATE_URLS[..=ONE_HOUR_AGO_BATCH_INDEX].iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(transport.requests(), expected);
    }

    #[test]
    fn latest_500_does_not_fall_back() {
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n")
                .insert_status(LATEST_URL, 500),
        );
        let source = listed_source(transport.clone());

        let err = source
            .fetch_batch(since_batch_start(), 10)
            .expect_err("500 必须立即失败");
        assert!(matches!(err, IngestError::HttpStatus { status: 500, .. }));
        assert_eq!(
            transport.requests(),
            [LISTING_URL, LATEST_URL].map(str::to_owned)
        );
    }

    #[test]
    fn direct_zip_404_does_not_fall_back() {
        let transport = Arc::new(RecordingTransport::default().insert_status(LATEST_URL, 404));
        let source = GdeltGkgSource::new(
            SourceId::new("gdelt.gkg").expect("合法"),
            url::Url::parse(LATEST_URL).expect("合法"),
            transport.clone(),
        );

        let err = source
            .fetch_batch(since_batch_start(), 10)
            .expect_err("直接 ZIP 的 404 必须立即失败");
        assert!(matches!(err, IngestError::HttpStatus { status: 404, .. }));
        assert_eq!(transport.requests(), [LATEST_URL].map(str::to_owned));
    }

    #[test]
    fn invalid_batch_filename_is_an_explicit_error() {
        let transport = Arc::new(
            RecordingTransport::default().insert(LISTING_URL, "100 hash not-a-batch.gkg.csv.zip\n"),
        );
        let source = listed_source(transport.clone());

        let err = source
            .fetch_batch(since_batch_start(), 10)
            .expect_err("非法批次文件名必须报错");
        match err {
            IngestError::Gkg(message) => {
                assert!(message.contains("批次文件名无效"), "{message}");
                assert!(message.contains("not-a-batch.gkg.csv.zip"), "{message}");
            }
            other => panic!("应返回批次文件名错误，实际为 {other}"),
        }
        assert_eq!(transport.requests(), [LISTING_URL].map(str::to_owned));
    }

    #[test]
    fn non_utf8_listing_is_an_error() {
        let transport =
            Arc::new(RecordingTransport::default().insert(LISTING_URL, vec![0xff, 0xfe, 0xfd]));
        let source = listed_source(transport.clone());

        let err = source
            .fetch_batch(since_batch_start(), 10)
            .expect_err("非 UTF-8 清单必须报错");
        assert!(
            matches!(&err, IngestError::Gkg(message) if message.contains("UTF-8")),
            "{err}"
        );
        assert_eq!(transport.requests(), [LISTING_URL].map(str::to_owned));
    }

    #[test]
    fn missing_listing_entry_is_an_error() {
        let transport = Arc::new(crate::transport::StaticTransport::new().insert(
            "https://data.example/gdeltv2/lastupdate.txt",
            "100 aaa x.export.CSV.zip",
        ));
        let source = GdeltGkgSource::new(
            SourceId::new("gdelt.gkg").expect("合法"),
            url::Url::parse("https://data.example/gdeltv2/lastupdate.txt").expect("合法"),
            transport,
        );
        let err = source.fetch_batch(Utc::now(), 10).expect_err("必须报错");
        assert!(matches!(err, IngestError::Gkg(_)), "{err}");
    }

    #[test]
    fn window_fetch_aggregates_adjacent_batches_in_chronological_order() {
        let previous = row_at(
            "https://news.example/previous",
            Some("前一批次"),
            "",
            DateTime::parse_from_rfc3339("2026-12-11T12:50:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        );
        let latest = row_at(
            "https://news.example/latest",
            Some("后一批次"),
            "",
            DateTime::parse_from_rfc3339("2026-12-11T13:05:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        );
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n")
                .insert(PREVIOUS_URL, previous)
                .insert(LATEST_URL, latest),
        );
        let source = listed_source(transport.clone());
        let window = custom_window("2026-12-11T12:45:00Z", "2026-12-11T13:15:00Z");

        let items = source.fetch_window(&window, 10).expect("两个批次完整");
        let urls: Vec<&str> = items.iter().map(|item| item.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://news.example/previous",
                "https://news.example/latest"
            ]
        );
        assert_eq!(
            transport.requests(),
            [LISTING_URL, PREVIOUS_URL, LATEST_URL].map(str::to_owned)
        );
    }

    #[test]
    fn window_fetch_filters_future_records_before_applying_limit() {
        let future = row_at(
            "https://news.example/future",
            Some("窗口右边界"),
            "",
            DateTime::parse_from_rfc3339("2026-12-11T13:15:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        );
        let inside = row_at(
            "https://news.example/inside",
            Some("窗口内"),
            "",
            DateTime::parse_from_rfc3339("2026-12-11T13:05:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        );
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n")
                .insert(LATEST_URL, format!("{future}\n{inside}\n")),
        );
        let source = listed_source(transport);
        let window = custom_window("2026-12-11T13:00:00Z", "2026-12-11T13:15:00Z");

        let items = source.fetch_window(&window, 1).expect("窗口内有一条");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://news.example/inside");
    }

    #[test]
    fn window_fetch_fails_when_any_required_batch_is_missing() {
        let previous = row_at(
            "https://news.example/previous",
            Some("前一批次"),
            "",
            DateTime::parse_from_rfc3339("2026-12-11T12:50:00Z")
                .expect("合法时间")
                .with_timezone(&Utc),
        );
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, "100 hash 20261211130000.gkg.csv.zip\n")
                .insert(PREVIOUS_URL, previous)
                .insert_status(LATEST_URL, 404),
        );
        let source = listed_source(transport.clone());
        let window = custom_window("2026-12-11T12:45:00Z", "2026-12-11T13:15:00Z");

        let err = source
            .fetch_window(&window, 1)
            .expect_err("即使限额已满，缺一个必需批次也必须整窗失败");
        assert!(err.to_string().contains("404"), "{err}");
        assert_eq!(
            transport.requests(),
            [LISTING_URL, PREVIOUS_URL, LATEST_URL].map(str::to_owned)
        );
    }

    #[test]
    fn window_fetch_rejects_a_listing_that_does_not_cover_the_window() {
        let transport = Arc::new(
            RecordingTransport::default()
                .insert(LISTING_URL, "100 hash 20261211124500.gkg.csv.zip\n"),
        );
        let source = listed_source(transport.clone());
        let window = custom_window("2026-12-11T12:45:00Z", "2026-12-11T13:15:00Z");

        let err = source
            .fetch_window(&window, 10)
            .expect_err("清单未覆盖窗口末尾必须失败");
        let message = err.to_string();
        assert!(message.contains("清单"), "{message}");
        assert!(message.contains("20261211130000"), "{message}");
        assert_eq!(transport.requests(), [LISTING_URL].map(str::to_owned));
    }
}
