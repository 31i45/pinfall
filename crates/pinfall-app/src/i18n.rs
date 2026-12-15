//! 界面文案：全部来自 `assets/i18n/*.json`，代码中不出现硬编码文案。
//!
//! 两种语言在启动时一起解析：任何缺失字段都会直接失败，而不是在运行时显示
//! 空字符串或回退成另一种语言的字符串。

use serde::Deserialize;

use pinfall_platform::{EffectKind, UnavailableReason};
use pinfall_types::{HotState, Trend};

const ZH_JSON: &str = include_str!("../../../assets/i18n/zh.json");
const EN_JSON: &str = include_str!("../../../assets/i18n/en.json");

/// 界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// 中文。
    Zh,
    /// 英文。
    En,
}

impl Language {
    /// 由系统区域名推断；无法判断时返回 `None`。
    pub fn from_locale(locale: &str) -> Option<Self> {
        let normalized = locale.trim().to_ascii_lowercase();
        if normalized.starts_with("zh") {
            Some(Self::Zh)
        } else if normalized.starts_with("en") {
            Some(Self::En)
        } else {
            None
        }
    }

    /// 稳定代码，用于设置持久化。
    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

/// i18n 解析错误。
#[derive(Debug, thiserror::Error)]
pub enum I18nError {
    /// JSON 结构不合法或缺少字段。
    #[error("i18n asset error: {0}")]
    Json(#[from] serde_json::Error),
}

/// 全部界面文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Labels {
    /// 应用名称。
    pub app: AppLabels,
    /// 时间控制。
    pub time: TimeLabels,
    /// 图例。
    pub legend: LegendLabels,
    /// 统计与空状态。
    pub stats: StatsLabels,
    /// 悬停浮现。
    pub hover: HoverLabels,
    /// 趋势。
    pub trend: TrendLabels,
    /// 热点状态。
    pub state: StateLabels,
    /// 检查器。
    pub inspector: InspectorLabels,
    /// 托盘。
    pub tray: TrayText,
    /// 能力不可用原因。
    pub capability: CapabilityLabels,
    /// 语言名称。
    pub language: LanguageLabels,
    /// 顶栏溢出菜单。
    pub menu: MenuLabels,
    /// 桌面浮窗。
    pub float: FloatLabels,
    /// 窗口对比。
    pub diff: DiffLabels,
    /// 导出。
    pub export: ExportLabels,
    /// 状态与错误提示。
    pub status: StatusLabels,
}

/// 应用名称。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppLabels {
    /// 名称。
    pub title: String,
}

/// 时间控制文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeLabels {
    /// 日。
    pub day: String,
    /// 周。
    pub week: String,
    /// 月。
    pub month: String,
    /// 上一个窗口（提示）。
    pub prev: String,
    /// 下一个窗口（提示）。
    pub next: String,
    /// 开始回放（提示）。
    pub play: String,
    /// 暂停回放（提示）。
    pub pause: String,
    /// 窗口范围模板，含 `{start}` 与 `{end}`。
    pub range: String,
}

/// 图例文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegendLabels {
    /// 无数据。
    pub none: String,
    /// 少量。
    pub low: String,
    /// 稳定。
    pub stable: String,
    /// 热点。
    pub hot: String,
    /// 底图与热点定位说明（完整版）。
    pub basemap_note: String,
    /// 底图与热点定位说明（窄窗短版）。
    pub basemap_note_short: String,
}

/// 统计与空状态。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatsLabels {
    /// 空窗口提示。
    pub empty_window: String,
    /// 演示数据覆盖范围提示。
    pub demo_notice: String,
    /// 真实数据来源与生成时间模板，含 `{time}` 与 `{origin}`。
    pub data_as_of: String,
    /// 示例地图提示。
    pub sample_grid: String,
    /// 覆盖完整模板，含 `{observed}` 与 `{expected}`。
    pub coverage_complete: String,
    /// 部分覆盖模板，含 `{observed}` 与 `{expected}`。
    pub coverage_partial: String,
    /// 覆盖未知提示（无 GDELT 批次记录、旧数据或文件源）。
    pub coverage_unknown: String,
}

/// 悬停浮现文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoverLabels {
    /// 关键词标签。
    pub keywords: String,
    /// 热度模板，含 `{percent}`。
    pub heat: String,
    /// 趋势标签。
    pub trend: String,
}

/// 趋势文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrendLabels {
    /// 上升。
    pub up: String,
    /// 平稳。
    pub flat: String,
    /// 下降。
    pub down: String,
}

/// 热点状态文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateLabels {
    /// 基线不足。
    pub unknown: String,
    /// 首次出现。
    pub new: String,
    /// 新爆发。
    pub erupting: String,
    /// 持续。
    pub sustained: String,
    /// 升温。
    pub heating: String,
    /// 降温。
    pub cooling: String,
    /// 消退。
    pub fading: String,
    /// 迁移。
    pub migrated: String,
}

/// 检查器文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectorLabels {
    /// 标题。
    pub title: String,
    /// 关闭。
    pub close: String,
    /// 关键词。
    pub keywords: String,
    /// 热度曲线。
    pub heat_curve: String,
    /// 来源数模板，含 `{sources}` 与 `{docs}`。
    pub sources: String,
    /// 无关键词。
    pub no_keywords: String,
    /// 关键词仅展示 Top 5，其余数量提示模板，含 `{n}`。
    pub more: String,
    /// 历史加载中。
    pub history_loading: String,
    /// 历史不可用。
    pub history_unavailable: String,
    /// 历史数据不足。
    pub history_insufficient: String,
    /// 当前热度模板，含 `{percent}`。
    pub heat_value: String,
}

/// 托盘文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrayText {
    /// 图标提示。
    pub tooltip: String,
    /// 显示。
    pub show: String,
    /// 隐藏。
    pub hide: String,
    /// 置顶。
    pub always_on_top: String,
    /// 点击穿透。
    pub click_through: String,
    /// 退出。
    pub exit: String,
}

/// 能力原因文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityLabels {
    /// 平台未实现。
    pub platform_not_implemented: String,
}

/// 语言名称。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageLabels {
    /// 中文。
    pub zh: String,
    /// 英文。
    pub en: String,
}

/// 顶栏溢出菜单文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuLabels {
    /// 菜单按钮提示。
    pub more: String,
    /// 语言子菜单。
    pub language: String,
    /// 开启对比。
    pub compare: String,
    /// 关闭对比。
    pub compare_off: String,
}

/// 浮窗文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatLabels {
    /// 标题。
    pub title: String,
    /// 开关。
    pub toggle: String,
    /// 关闭。
    pub close: String,
    /// 操作提示。
    pub hint: String,
}

/// 窗口对比文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffLabels {
    /// 顶栏下方摘要模板，含 `{before}`、`{after}`、`{added}`、`{removed}`、`{heated}`、`{cooled}`。
    pub summary: String,
    /// 计算中。
    pub computing: String,
    /// 入口不可用：数据源不是本地库。
    pub unavailable: String,
    /// 入口不可用：可用窗口不足两个。
    pub too_few_windows: String,
    /// 当前已是最早窗口，没有上一窗口可对比。
    pub no_previous: String,
    /// 对比失败模板，含 `{detail}`。
    pub error: String,
}

/// 导出文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportLabels {
    /// 保存对话框的标题与文件类型名。
    pub title: String,
    /// 菜单项文本。
    pub open: String,
    /// 导出成功模板，含 `{path}`。
    pub saved: String,
    /// 入口不可用：数据源不是本地库。
    pub unavailable: String,
    /// 导出失败模板，含 `{detail}`。
    pub error: String,
}

/// 状态与错误提示。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusLabels {
    /// 托盘不可用模板，含 `{detail}`。
    pub tray_unavailable: String,
    /// 中文字体缺失。
    pub cjk_font_missing: String,
    /// 窗口加载失败模板，含 `{detail}`。
    pub window_error: String,
    /// 设置保存失败模板，含 `{detail}`。
    pub settings_save_failed: String,
    /// 设置读取失败并恢复默认值模板，含 `{detail}`。
    pub settings_load_failed: String,
    /// 默认实时模式加载标题。
    pub live_loading: String,
    /// 默认实时模式加载说明。
    pub live_loading_hint: String,
    /// 实时模式失败标题。
    pub live_failed_title: String,
    /// 实时模式失败模板，含 `{detail}`。
    pub live_failed: String,
    /// 实时更新失败但显示上次真实数据，含 `{detail}`。
    pub live_stale: String,
    /// 重试。
    pub live_retry: String,
    /// 退出。
    pub live_exit: String,
    /// 特效降级模板，含 `{effect}` 与 `{reason}`。
    pub effect_downgraded: String,
}

impl Labels {
    /// 热点状态文案。
    pub fn state(&self, state: HotState) -> &str {
        match state {
            HotState::Unknown => &self.state.unknown,
            HotState::New => &self.state.new,
            HotState::Erupting => &self.state.erupting,
            HotState::Sustained => &self.state.sustained,
            HotState::Heating => &self.state.heating,
            HotState::Cooling => &self.state.cooling,
            HotState::Fading => &self.state.fading,
            HotState::Migrated => &self.state.migrated,
        }
    }

    /// 趋势文案。
    pub fn trend(&self, trend: Trend) -> &str {
        match trend {
            Trend::Up => &self.trend.up,
            Trend::Flat => &self.trend.flat,
            Trend::Down => &self.trend.down,
        }
    }

    /// 能力不可用原因文案。
    pub fn capability_reason(&self, reason: UnavailableReason) -> &str {
        match reason {
            UnavailableReason::PlatformNotImplemented => &self.capability.platform_not_implemented,
        }
    }

    /// 窗口特效名称。
    pub fn effect_name(&self, effect: EffectKind) -> &str {
        match effect {
            EffectKind::AlwaysOnTop => &self.tray.always_on_top,
            EffectKind::ClickThrough => &self.tray.click_through,
        }
    }

    /// 语言名称。
    pub fn language_name(&self, language: Language) -> &str {
        match language {
            Language::Zh => &self.language.zh,
            Language::En => &self.language.en,
        }
    }
}

/// 双语文案表。
#[derive(Debug, Clone)]
pub struct I18n {
    zh: Labels,
    en: Labels,
    language: Language,
}

impl I18n {
    /// 解析内嵌的两种语言。
    pub fn embedded(language: Language) -> Result<Self, I18nError> {
        Ok(Self {
            zh: serde_json::from_str(ZH_JSON)?,
            en: serde_json::from_str(EN_JSON)?,
            language,
        })
    }

    /// 当前语言的文案。
    pub fn labels(&self) -> &Labels {
        match self.language {
            Language::Zh => &self.zh,
            Language::En => &self.en,
        }
    }

    /// 当前语言。
    pub fn language(&self) -> Language {
        self.language
    }

    /// 切换语言。
    pub fn set_language(&mut self, language: Language) {
        self.language = language;
    }
}

/// 简单模板替换：`{key}` 替换为对应值；未知占位符保持原样。
pub fn fill(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in pairs {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_parse_with_identical_shape() {
        let zh: serde_json::Value = serde_json::from_str(ZH_JSON).expect("中文资产合法");
        let en: serde_json::Value = serde_json::from_str(EN_JSON).expect("英文资产合法");
        let mut zh_keys = std::collections::BTreeSet::new();
        let mut en_keys = std::collections::BTreeSet::new();
        collect_keys(&zh, String::new(), &mut zh_keys);
        collect_keys(&en, String::new(), &mut en_keys);
        assert_eq!(zh_keys, en_keys);

        let i18n = I18n::embedded(Language::Zh).expect("加载中英文案");
        assert!(!i18n.labels().app.title.is_empty());
        assert_eq!(i18n.labels().language.zh, "中文");
        assert_eq!(i18n.labels().state(HotState::Unknown), "基线不足");
        assert_eq!(i18n.en.state(HotState::Unknown), "No baseline");
    }

    fn collect_keys(
        value: &serde_json::Value,
        prefix: String,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        if let serde_json::Value::Object(map) = value {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                if child.is_object() {
                    collect_keys(child, path, out);
                } else {
                    out.insert(path);
                }
            }
        }
    }

    #[test]
    fn locale_mapping_is_explicit() {
        assert_eq!(Language::from_locale("zh-CN"), Some(Language::Zh));
        assert_eq!(Language::from_locale("zh_TW"), Some(Language::Zh));
        assert_eq!(Language::from_locale("en-US"), Some(Language::En));
        assert_eq!(Language::from_locale("ja-JP"), None);
    }

    #[test]
    fn template_fill_is_literal() {
        assert_eq!(fill("a {x} b {y}", &[("x", "1"), ("y", "2")]), "a 1 b 2");
        assert_eq!(fill("{missing}", &[]), "{missing}");
    }
}
