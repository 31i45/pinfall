//! 导出：HeatField canonical JSON、JSON 包、地点×关键词 CSV、地图 PNG。
//!
//! 库与 CLI/桌面端共用：CLI 只保留 clap 参数与地图资产加载，桌面端只负责选路径与
//! 提示；统计与渲染算法都在这里，任何调用方都不得复制一份。
//!
//! PNG 与桌面渲染共用**同一份视觉模型**：`pinfall-render` 以 `default-features = false`
//! 引入，取 `Theme` + `Camera` + `SceneFrame` 做 CPU 栅格化，因此导出不需要 GPU 上下文，
//! 也不会因颜色曲线出现第二份实现。颜色与点径全部来自 `assets/theme.v1.json`；
//! 点阵资产由调用方传入，库内不读工作区路径。

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use pinfall_store::{SourceContribution, Store};
use pinfall_types::{
    GridAsset, HeatCell, HeatField, HotState, Lang, Trend, Window, to_canonical_json,
    to_canonical_json_pretty,
};
use serde::Serialize;

mod render;

/// 导出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// 纯 HeatField v3 canonical JSON（缩进版）。
    Heatfield,
    /// 包含快照元信息、来源贡献的 JSON 包（紧凑 canonical）。
    Json,
    /// 地点×关键词长表 CSV。
    Csv,
    /// 地图 PNG 预览。
    Png,
}

impl ExportFormat {
    /// 全部格式，界面按此顺序排列。
    pub const ALL: [Self; 4] = [Self::Heatfield, Self::Json, Self::Csv, Self::Png];

    /// 文件扩展名（原生保存对话框的默认扩展名）。
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Heatfield | Self::Json => "json",
            Self::Csv => "csv",
            Self::Png => "png",
        }
    }

    /// 默认文件名的后缀片段。
    const fn suffix(self) -> &'static str {
        match self {
            Self::Heatfield => "heatfield",
            Self::Json => "bundle",
            Self::Csv => "places-keywords",
            Self::Png => "map",
        }
    }
}

/// 导出错误。
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// 库读取失败（缺快照、摘要不一致等）。
    #[error("存储错误：{0}")]
    Store(#[from] pinfall_store::StoreError),
    /// 契约错误（canonical 序列化、点阵资产解码）。
    #[error("契约错误：{0}")]
    Contract(#[from] pinfall_types::Error),
    /// 文件读写失败。
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    /// JSON 序列化失败。
    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),
    /// PNG 编码失败。
    #[error("PNG 错误：{0}")]
    Png(#[from] png::EncodingError),
    /// 渲染层错误（主题令牌、地图资产、场景与档位不一致）。
    #[error("渲染错误：{0}")]
    Render(#[from] pinfall_render::RenderError),
    /// 导出内容非法（例如关键词下标越界）。
    #[error("导出错误：{0}")]
    Export(String),
    /// 该格式无法只凭 HeatField 产出。
    #[error("导出格式不支持：{0}")]
    Unsupported(&'static str),
}

/// 从库导出并返回写入路径。
///
/// `out` 是既有目录时自动拼接 [`default_file_name`]，否则按文件路径写入；
/// 父目录不存在时创建。JSON 包需要库内的来源贡献，其余格式只依赖快照。
pub fn export_store(
    store: &Store,
    window: &Window,
    format: ExportFormat,
    out: &Path,
    grid: Option<&GridAsset>,
) -> Result<PathBuf, ExportError> {
    let snapshot = store.snapshot(window)?;
    let bytes = match format {
        ExportFormat::Heatfield => heatfield_bytes(&snapshot.field)?,
        ExportFormat::Json => {
            let sources = store.source_contributions(window)?;
            bundle_bytes(&snapshot, &sources)?
        }
        ExportFormat::Csv => csv_bytes(&snapshot.field)?,
        ExportFormat::Png => render::render(&snapshot.field, grid)?,
    };
    write_output(out, window, format, &bytes)
}

/// 从单个 HeatField 导出（桌面端演示/文件源没有库时的备用入口）。
///
/// 只支持 Heatfield/CSV/PNG：JSON 包要写快照摘要与来源贡献，必须走
/// [`export_store`]，这里显式报错而不是伪造元信息。
pub fn export_field(
    field: &HeatField,
    format: ExportFormat,
    out: &Path,
    grid: Option<&GridAsset>,
) -> Result<PathBuf, ExportError> {
    let bytes = match format {
        ExportFormat::Heatfield => heatfield_bytes(field)?,
        ExportFormat::Csv => csv_bytes(field)?,
        ExportFormat::Png => render::render(field, grid)?,
        ExportFormat::Json => {
            return Err(ExportError::Unsupported(
                "JSON 包需要本地库的快照摘要与来源贡献，请用 export_store",
            ));
        }
    };
    write_output(out, &field.window, format, &bytes)
}

/// 默认文件名：`pinfall-<粒度>-<窗口起始日>-<后缀>.<扩展名>`。
pub fn default_file_name(window: &Window, format: ExportFormat) -> String {
    let slug = window.granularity.slug();
    let start = window.start_utc.format("%Y%m%d");
    format!(
        "pinfall-{slug}-{start}-{}.{}",
        format.suffix(),
        format.extension()
    )
}

fn heatfield_bytes(field: &HeatField) -> Result<Vec<u8>, ExportError> {
    let mut text = to_canonical_json_pretty(field)?;
    text.push('\n');
    Ok(text.into_bytes())
}

#[derive(Serialize)]
struct ExportBundle<'a> {
    schema: u16,
    exported_at: DateTime<Utc>,
    algo_version: &'a str,
    config_hash: &'a str,
    digest: &'a str,
    heatfield: &'a HeatField,
    sources: &'a [SourceContribution],
}

fn bundle_bytes(
    snapshot: &pinfall_store::StoredSnapshot,
    sources: &[SourceContribution],
) -> Result<Vec<u8>, ExportError> {
    let bundle = ExportBundle {
        schema: snapshot.field.schema,
        exported_at: Utc::now(),
        algo_version: &snapshot.algo_version,
        config_hash: &snapshot.config_hash,
        digest: &snapshot.digest,
        heatfield: &snapshot.field,
        sources,
    };
    let mut text = to_canonical_json(&bundle)?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn write_output(
    out: &Path,
    window: &Window,
    format: ExportFormat,
    bytes: &[u8],
) -> Result<PathBuf, ExportError> {
    let path = if out.is_dir() {
        out.join(default_file_name(window, format))
    } else {
        out.to_path_buf()
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, bytes)?;
    Ok(path)
}

const CSV_HEADER: [&str; 21] = [
    "place_kind",
    "place_id",
    "name_en",
    "name_zh",
    "lat",
    "lon",
    "heat",
    "state",
    "trend",
    "doc_count",
    "independent_sources",
    "coverage_raw",
    "sources_raw",
    "velocity_z",
    "concentration_raw",
    "keyword",
    "keyword_lang",
    "tf",
    "df",
    "tf_idf",
    "burst",
];

/// 地点×关键词长表。
///
/// 逐字节复现此前 `csv` crate 的默认输出（`,` 分隔、`\n` 结束、仅必要时加引号），
/// 因此不额外引入 CSV 依赖：字段含 `,`、`"`、`\r`、`\n` 时加引号并双写引号。
fn csv_bytes(field: &HeatField) -> Result<Vec<u8>, ExportError> {
    let mut out = String::new();
    push_csv_record(&mut out, &CSV_HEADER.map(str::to_owned));

    for cell in &field.cells {
        if cell.top_keywords.is_empty() {
            let mut row = Vec::with_capacity(CSV_HEADER.len());
            push_cell_columns(&mut row, cell);
            row.extend(std::iter::repeat_n(String::new(), 6));
            push_csv_record(&mut out, &row);
            continue;
        }
        for index in &cell.top_keywords {
            let keyword = field.keywords.get(*index as usize).ok_or_else(|| {
                ExportError::Export(format!("HeatCell::top_keywords 下标越界：{index}"))
            })?;
            let mut row = Vec::with_capacity(CSV_HEADER.len());
            push_cell_columns(&mut row, cell);
            row.push(keyword.term.clone());
            row.push(lang_slug(keyword.lang).to_owned());
            row.push(keyword.tf.to_string());
            row.push(keyword.df.to_string());
            row.push(format!("{:.4}", keyword.tf_idf));
            row.push(format!("{:.4}", keyword.burst));
            push_csv_record(&mut out, &row);
        }
    }

    Ok(out.into_bytes())
}

fn push_csv_record(out: &mut String, fields: &[String]) {
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        push_csv_field(out, field);
    }
    out.push('\n');
}

fn push_csv_field(out: &mut String, field: &str) {
    if !field.contains([',', '"', '\r', '\n']) {
        out.push_str(field);
        return;
    }
    out.push('"');
    for character in field.chars() {
        if character == '"' {
            out.push('"');
        }
        out.push(character);
    }
    out.push('"');
}

fn push_cell_columns(row: &mut Vec<String>, cell: &HeatCell) {
    let (kind, id) = match &cell.place {
        pinfall_types::PlaceId::Country(code) => ("country", code.as_str().to_owned()),
        pinfall_types::PlaceId::City(id) => ("city", id.get().to_string()),
    };
    row.push(kind.to_owned());
    row.push(id);
    row.push(cell.name_en.clone());
    row.push(cell.name_zh.clone());
    row.push(format!("{:.4}", cell.lat));
    row.push(format!("{:.4}", cell.lon));
    row.push(format!("{:.4}", cell.heat));
    row.push(hot_state_slug(cell.state).to_owned());
    row.push(trend_slug(cell.trend).to_owned());
    row.push(cell.doc_count.to_string());
    row.push(cell.independent_sources.to_string());
    row.push(cell.breakdown.coverage_raw.to_string());
    row.push(cell.breakdown.sources_raw.to_string());
    row.push(format!("{:.4}", cell.breakdown.velocity_z));
    row.push(format!("{:.4}", cell.breakdown.concentration_raw));
}

fn hot_state_slug(state: HotState) -> &'static str {
    match state {
        HotState::Unknown => "unknown",
        HotState::New => "new",
        HotState::Erupting => "erupting",
        HotState::Sustained => "sustained",
        HotState::Heating => "heating",
        HotState::Cooling => "cooling",
        HotState::Fading => "fading",
        HotState::Migrated => "migrated",
    }
}

fn trend_slug(trend: Trend) -> &'static str {
    match trend {
        Trend::Up => "up",
        Trend::Flat => "flat",
        Trend::Down => "down",
    }
}

fn lang_slug(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "zh",
        Lang::En => "en",
        Lang::Fr => "fr",
        Lang::De => "de",
        Lang::Es => "es",
        Lang::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_store::{SnapshotMeta, StoreSettings};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间早于纪元")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pinfall-export-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    fn sample_field() -> HeatField {
        let field: HeatField =
            serde_json::from_str(include_str!("../../../fixtures/heatfield.v3.sample.json"))
                .expect("内嵌样例合法");
        field.validate().expect("样例通过契约校验");
        field
    }

    /// 与 CLI 同样的写入方式：真实快照（含摘要校验）与当前设置指纹。
    fn store_with(field: &HeatField) -> Store {
        let store = Store::open_in_memory().expect("内存库");
        let settings = StoreSettings::current().expect("当前存储设置");
        store
            .save_snapshot(field, &SnapshotMeta::new(settings.config_hash, Vec::new()))
            .expect("保存快照");
        store
    }

    fn grid() -> GridAsset {
        GridAsset::decode(include_bytes!("../../../assets/world.grid.v1.bin"))
            .expect("内嵌地图可解码")
    }

    #[test]
    fn default_names_follow_window_and_format() {
        let field = sample_field();
        let names: Vec<String> = ExportFormat::ALL
            .iter()
            .map(|format| default_file_name(&field.window, *format))
            .collect();
        assert_eq!(
            names,
            vec![
                "pinfall-day-20261210-heatfield.json".to_owned(),
                "pinfall-day-20261210-bundle.json".to_owned(),
                "pinfall-day-20261210-places-keywords.csv".to_owned(),
                "pinfall-day-20261210-map.png".to_owned(),
            ]
        );
    }

    #[test]
    fn heatfield_export_is_canonical_json_with_trailing_newline() {
        let field = sample_field();
        let store = store_with(&field);
        let dir = temp_dir("heatfield");
        let path = export_store(&store, &field.window, ExportFormat::Heatfield, &dir, None)
            .expect("导出 heatfield");
        assert_eq!(
            path,
            dir.join(default_file_name(&field.window, ExportFormat::Heatfield))
        );
        let text = std::fs::read_to_string(&path).expect("读取 heatfield");
        let mut expected = to_canonical_json_pretty(&field).expect("canonical");
        expected.push('\n');
        assert_eq!(text, expected);
        let parsed: HeatField = serde_json::from_str(&text).expect("解析");
        parsed.validate().expect("导出结果合法");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn json_bundle_carries_snapshot_metadata_and_sources() {
        let field = sample_field();
        let store = store_with(&field);
        let dir = temp_dir("bundle");
        let path = export_store(&store, &field.window, ExportFormat::Json, &dir, None)
            .expect("导出 JSON 包");
        let text = std::fs::read_to_string(&path).expect("读取包");
        let bundle: serde_json::Value = serde_json::from_str(&text).expect("解析包");
        let snapshot = store.snapshot(&field.window).expect("快照");
        assert_eq!(bundle["schema"], serde_json::json!(field.schema));
        assert_eq!(bundle["digest"], serde_json::json!(snapshot.digest));
        assert_eq!(
            bundle["config_hash"],
            serde_json::json!(snapshot.config_hash)
        );
        assert_eq!(
            bundle["algo_version"],
            serde_json::json!(snapshot.algo_version)
        );
        assert!(bundle["heatfield"].is_object(), "必须内嵌完整 HeatField");
        assert!(
            bundle["heatfield"]["provenance"].is_object(),
            "v3 包必须带 provenance"
        );
        assert!(
            bundle["heatfield"]["cells"][0]["raw_score"].is_number(),
            "v3 单元必须带 raw_score"
        );
        assert!(
            bundle["heatfield"]["cells"][0]["baseline"]["state_basis"].is_string(),
            "v3 单元必须带基线证据"
        );
        assert!(bundle["sources"].is_array(), "必须给出来源贡献");
        assert!(bundle["exported_at"].is_string());
        // 紧凑 canonical：解析后重新序列化必须与文件字节一致（去掉结尾换行）。
        let mut canonical = to_canonical_json(&bundle).expect("canonical");
        canonical.push('\n');
        assert_eq!(text, canonical);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn csv_rows_match_the_header_width_and_keyword_expansion() {
        let field = sample_field();
        let store = store_with(&field);
        let dir = temp_dir("csv");
        let path =
            export_store(&store, &field.window, ExportFormat::Csv, &dir, None).expect("导出 CSV");
        let text = std::fs::read_to_string(&path).expect("读取 CSV");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], CSV_HEADER.join(","));
        let expected_rows: usize = field
            .cells
            .iter()
            .map(|cell| cell.top_keywords.len().max(1))
            .sum();
        assert_eq!(
            lines.len(),
            expected_rows + 1,
            "每个关键词一行，无关键词仍占一行"
        );
        for line in &lines {
            assert_eq!(line.split(',').count(), CSV_HEADER.len(), "{line}");
        }
        // 第一条数据行：东京的第一个关键词。
        let first = lines[1].split(',').collect::<Vec<_>>();
        assert_eq!(first[0], "city");
        assert_eq!(first[1], "1850147");
        assert_eq!(first[15], "earthquake");
        assert_eq!(first[16], "en");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn csv_quotes_delimiters_quotes_and_newlines() {
        let mut field = sample_field();
        field.keywords[0].term = "a,\"b\"\nc".to_owned();
        let bytes = csv_bytes(&field).expect("CSV 字节");
        let text = String::from_utf8(bytes).expect("UTF-8");
        assert!(
            text.contains("\"a,\"\"b\"\"\nc\""),
            "含分隔符/引号/换行的字段必须加引号并双写引号：{text}"
        );
    }

    #[test]
    fn png_export_is_deterministic_and_sized() {
        let field = sample_field();
        let store = store_with(&field);
        let grid = grid();
        let dir = temp_dir("png");
        let first = export_store(&store, &field.window, ExportFormat::Png, &dir, Some(&grid))
            .expect("导出 PNG");
        let second = dir.join("again.png");
        export_store(
            &store,
            &field.window,
            ExportFormat::Png,
            &second,
            Some(&grid),
        )
        .expect("二次导出 PNG");
        let first_bytes = std::fs::read(&first).expect("读取 PNG");
        assert_eq!(
            std::fs::read(&second).expect("读取二次 PNG"),
            first_bytes,
            "同一快照与主题令牌必须产出字节一致的 PNG"
        );
        let decoder = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(&first).expect("打开 PNG"),
        ));
        let reader = decoder.read_info().expect("PNG 头");
        assert_eq!(reader.info().width, 720);
        assert_eq!(reader.info().height, 360);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn repeated_export_of_same_store_is_byte_identical() {
        let field = sample_field();
        let store = store_with(&field);
        let dir = temp_dir("repeat");
        for format in [ExportFormat::Heatfield, ExportFormat::Csv] {
            let first = export_store(&store, &field.window, format, &dir, None).expect("首次导出");
            let second_path = dir.join("second.out");
            let second =
                export_store(&store, &field.window, format, &second_path, None).expect("二次导出");
            assert_eq!(
                std::fs::read(&first).expect("首次字节"),
                std::fs::read(&second).expect("二次字节"),
                "{format:?} 重复导出必须字节一致"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nested_target_path_is_created_and_file_path_is_used_as_is() {
        let field = sample_field();
        let store = store_with(&field);
        let dir = temp_dir("nested");
        let nested = dir.join("a").join("b").join("custom.json");
        let path = export_store(
            &store,
            &field.window,
            ExportFormat::Heatfield,
            &nested,
            None,
        )
        .expect("嵌套路径导出");
        assert_eq!(path, nested);
        assert!(nested.exists(), "父目录必须自动创建");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn field_export_supports_file_formats_but_rejects_json() {
        let field = sample_field();
        let dir = temp_dir("field");
        for (format, extension) in [
            (ExportFormat::Heatfield, "json"),
            (ExportFormat::Csv, "csv"),
            (ExportFormat::Png, "png"),
        ] {
            let path =
                export_field(&field, format, &dir, Some(&grid())).expect("裸 HeatField 导出");
            assert_eq!(
                path.extension().and_then(|value| value.to_str()),
                Some(extension)
            );
        }
        let error = export_field(&field, ExportFormat::Json, &dir, None)
            .expect_err("JSON 包必须要求本地库");
        assert!(matches!(error, ExportError::Unsupported(_)), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_snapshot_is_an_explicit_error() {
        let field = sample_field();
        let store = Store::open_in_memory().expect("内存库");
        let dir = temp_dir("missing");
        let error = export_store(&store, &field.window, ExportFormat::Heatfield, &dir, None)
            .expect_err("缺快照必须显式失败");
        assert!(matches!(error, ExportError::Store(_)), "{error}");
        assert!(
            !dir.join(default_file_name(&field.window, ExportFormat::Heatfield))
                .exists(),
            "失败时不得留下半成品"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn out_of_range_keyword_index_is_reported() {
        let mut field = sample_field();
        field.cells[0].top_keywords = vec![u32::MAX];
        let error = csv_bytes(&field).expect_err("下标越界必须报错");
        assert!(error.to_string().contains("下标越界"), "{error}");
    }

    #[test]
    fn stale_snapshot_is_rejected_for_every_store_export_format() {
        let field = sample_field();
        let dir = temp_dir("stale");
        let db = dir.join("pinfall.sqlite");
        {
            let store = Store::open(&db).expect("打开存储");
            let settings = StoreSettings::current().expect("当前设置");
            store
                .save_snapshot(&field, &SnapshotMeta::new(settings.config_hash, Vec::new()))
                .expect("保存快照");
        }

        let mut stale = StoreSettings::current().expect("默认设置");
        stale.algo_version = "heat-9.9.9+geo-9.9.9+kw-9.9.9".to_owned();
        let store = Store::open_with(&db, stale).expect("以过期版本打开");
        for format in ExportFormat::ALL {
            let error = export_store(&store, &field.window, format, &dir, None)
                .expect_err("过期快照必须拒绝导出");
            assert!(
                matches!(
                    error,
                    ExportError::Store(pinfall_store::StoreError::AlgoVersionMismatch { .. })
                ),
                "{format:?}: {error}"
            );
        }

        let mut stale = StoreSettings::current().expect("默认设置");
        stale.config_hash = "stale-config-hash".to_owned();
        let store = Store::open_with(&db, stale).expect("以过期配置打开");
        for format in ExportFormat::ALL {
            let error = export_store(&store, &field.window, format, &dir, None)
                .expect_err("过期配置必须拒绝导出");
            assert!(
                matches!(
                    error,
                    ExportError::Store(pinfall_store::StoreError::ConfigHashMismatch { .. })
                ),
                "{format:?}: {error}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
