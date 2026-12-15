//! 界面文案：全部来自 `assets/i18n/*.json`，代码中不出现硬编码文案。
//!
//! 两种语言在启动时一起解析：任何缺失字段都会直接失败，而不是在运行时显示
//! 空字符串或回退成另一种语言的字符串。

use serde::Deserialize;

use pinfall_platform::{EffectKind, UnavailableReason};

use crate::settings::MotionChoice;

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
    /// 窗口范围。
    pub time: TimeLabels,
    /// 图例。
    pub legend: LegendLabels,
    /// 统计与空状态。
    pub stats: StatsLabels,
    /// 数据新鲜度徽标。
    pub freshness: FreshnessLabels,
    /// 悬停浮现。
    pub hover: HoverLabels,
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
    /// 动效策略名称。
    pub motion: MotionLabels,
    /// 本地库选择对话框。
    pub library: LibraryLabels,
    /// 桌面浮窗。
    pub float: FloatLabels,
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

/// 窗口范围文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeLabels {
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
    /// 数据截至模板，含 `{end}`。
    pub as_of_end: String,
    /// 数据来源模板，含 `{origin}` 与 `{time}`。
    pub source_note: String,
}

/// 数据新鲜度徽标文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FreshnessLabels {
    /// 数据新鲜。
    pub fresh: String,
    /// 数据陈旧。
    pub stale: String,
    /// 数据过期。
    pub expired: String,
    /// 演示数据。
    pub demo: String,
    /// 更新于 X 分钟前，含 `{n}`。
    pub updated_minutes: String,
    /// 更新于 X 小时前，含 `{n}`。
    pub updated_hours: String,
    /// 更新于 X 天前，含 `{n}`。
    pub updated_days: String,
}

/// 悬停浮现文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoverLabels {
    /// 关键词标签。
    pub keywords: String,
}

/// 检查器文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectorLabels {
    /// 关闭。
    pub close: String,
    /// 关键词。
    pub keywords: String,
    /// 窗口起止模板，含 `{range}`。
    pub window: String,
    /// 来源数模板，含 `{sources}` 与 `{docs}`。
    pub sources: String,
    /// 无关键词。
    pub no_keywords: String,
    /// 关键词仅展示 Top 5，其余数量提示模板，含 `{n}`。
    pub more: String,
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
    /// 尚未探测（需要运行时创建的资源）。
    pub not_probed: String,
    /// 运行时创建失败。
    pub tray_creation_failed: String,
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
    /// 动效子菜单。
    pub motion: String,
    /// 浮窗点击穿透开关。
    pub click_through: String,
    /// 立即刷新。
    pub refresh: String,
    /// 选择本地库。
    pub open_library: String,
    /// 重新显示托盘图标。
    pub restore_tray: String,
    /// 退出 Pinfall。
    pub exit: String,
}

/// 动效策略名称。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionLabels {
    /// 跟随系统。
    pub auto: String,
    /// 强制减少动画。
    pub on: String,
    /// 强制保留全部动效。
    pub off: String,
}

/// 本地库选择对话框文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryLabels {
    /// 对话框标题。
    pub open_title: String,
    /// 文件类型过滤器名称。
    pub filter_name: String,
}

/// 浮窗文案。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatLabels {
    /// 标题。
    pub title: String,
    /// 打开浮窗。
    pub toggle: String,
    /// 关闭浮窗。
    pub close: String,
    /// 源与报道数模板，含 `{sources}` 与 `{docs}`。
    pub counts: String,
}

/// 状态与错误提示。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusLabels {
    /// 托盘不可用模板，含 `{detail}`。
    pub tray_unavailable: String,
    /// 中文字体缺失。
    pub cjk_font_missing: String,
    /// 设置未能保存的持久标记，含 `{detail}`。
    pub settings_unsaved: String,
    /// 设置读取失败并恢复默认值模板，含 `{detail}`。
    pub settings_load_failed: String,
    /// 默认实时模式加载标题。
    pub live_loading: String,
    /// 加载阶段说明。
    pub live_phase: String,
    /// 已用时间模板，含 `{n}`。
    pub live_elapsed: String,
    /// 取消。
    pub live_cancel: String,
    /// 采集超时。
    pub live_timeout: String,
    /// 采集线程意外结束。
    pub live_interrupted: String,
    /// 实时模式失败标题。
    pub live_failed_title: String,
    /// 实时模式失败模板，含 `{detail}`。
    pub live_failed: String,
    /// 重试。
    pub live_retry: String,
    /// 退出。
    pub live_exit: String,
    /// 先用演示数据看看。
    pub live_demo: String,
    /// 首跑说明：纯本地、无账号、无大模型。
    pub first_run_note: String,
    /// 关闭≠退出的首次提示。
    pub tray_hint: String,
    /// 后台刷新失败模板，含 `{detail}`。
    pub refresh_failed: String,
    /// 正在更新模板，含 `{n}`。
    pub refresh_running: String,
    /// 已取消本次更新。
    pub refresh_cancelled: String,
    /// 手动刷新的最短间隔提示，含 `{n}`。
    pub refresh_too_soon: String,
    /// 特效降级模板，含 `{effect}` 与 `{reason}`。
    pub effect_downgraded: String,
    /// 托盘图标已恢复。
    pub tray_restored: String,
    /// 托盘图标仍不可用（持久提示），含 `{detail}`。
    pub tray_restore_failed: String,
    /// 本地库读取失败模板，含 `{detail}`。
    pub library_open_failed: String,
    /// 「N/M 源可用」模板，含 `{ok}` 与 `{total}`。
    pub sources_available: String,
    /// 来源状态浮层标题：说明数字来自最近一次刷新。
    pub sources_detail: String,
    /// 失败来源模板，含 `{detail}`。
    pub source_failed: String,
    /// 超时未返回的来源。
    pub source_timeout: String,
    /// 截止前未被启动的来源。
    pub source_cancelled: String,
}

impl Labels {
    /// 能力不可用原因文案。
    pub fn capability_reason(&self, reason: UnavailableReason) -> &str {
        match reason {
            UnavailableReason::PlatformNotImplemented => &self.capability.platform_not_implemented,
            UnavailableReason::NotProbed => &self.capability.not_probed,
            UnavailableReason::TrayCreationFailed => &self.capability.tray_creation_failed,
        }
    }

    /// 动效策略名称。
    pub fn motion_name(&self, choice: MotionChoice) -> &str {
        match choice {
            MotionChoice::Auto => &self.motion.auto,
            MotionChoice::On => &self.motion.on,
            MotionChoice::Off => &self.motion.off,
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
        assert_eq!(i18n.labels().freshness.stale, "陈旧");
        assert_eq!(i18n.en.freshness.stale, "Stale");

        // 已移除的展示面不得留下文案章节：状态与趋势只在数据里保留。
        assert!(zh.get("state").is_none());
        assert!(zh.get("trend").is_none());
        assert!(zh.get("diff").is_none());
        assert!(zh.get("export").is_none());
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
