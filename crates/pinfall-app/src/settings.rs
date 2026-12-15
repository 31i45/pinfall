//! 轻量设置持久化：只保存用户明确选择过的项，默认值不落盘。
//!
//! 不依赖 eframe 的 `persistence` feature（契约未启用），使用平台标准的用户配置
//! 目录 + JSON 文件。启动读取失败会恢复默认值并返回警告，保存失败必须显式返回错误，
//! 由界面提示。
//!
//! 当前写盘格式是 **v2**：`schema = 2` 作为信封字段，其余字段分组存放
//! （`window`/`camera`/`float`/`effects`/`motion`）。v1（只有
//! `language`/`float_position`/`float_open`/`float_click_through`）读取时自动迁移，
//! 迁移结果下一次写盘即成为 v2；未知 `schema` 值显式报错，不猜测含义。

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use pinfall_types::Granularity;
use serde::{Deserialize, Serialize};

use crate::i18n::Language;

/// 当前写盘格式版本。
pub const SCHEMA_V2: u32 = 2;

/// 语言偏好：自动（跟随系统）或明确指定。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSetting {
    /// 跟随系统。
    #[default]
    Auto,
    /// 中文。
    Zh,
    /// 英文。
    En,
}

impl LanguageSetting {
    /// 解析成实际语言；`Auto` 时使用系统语言，无法识别则用英文。
    pub fn resolve(self, system_locale: Option<&str>) -> Language {
        match self {
            Self::Zh => Language::Zh,
            Self::En => Language::En,
            Self::Auto => system_locale
                .and_then(Language::from_locale)
                .unwrap_or(Language::En),
        }
    }

    /// 由当前语言反推设置值。
    pub fn from_language(language: Language) -> Self {
        match language {
            Language::Zh => Self::Zh,
            Language::En => Self::En,
        }
    }
}

/// 观看窗口偏好。
///
/// `granularity` 决定恢复时挑哪一档窗口，`end_utc` 记录最后一次实际观看的窗口结束时刻。
/// 启动时仍在该粒度里选最新窗口：常驻应用必须跟着新数据走，不能被上次的结束时刻钉死。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WindowSettings {
    /// 观看粒度。
    pub granularity: Granularity,
    /// 最后一次观看窗口的结束时刻。
    pub end_utc: Option<DateTime<Utc>>,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            granularity: Granularity::Day,
            end_utc: None,
        }
    }
}

/// 相机视角偏好（经纬度 + 缩放）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CameraSettings {
    /// 视口中心纬度。
    pub lat: f32,
    /// 视口中心经度。
    pub lon: f32,
    /// 缩放倍率。
    pub zoom: f32,
}

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            lat: 0.0,
            lon: 0.0,
            zoom: 1.0,
        }
    }
}

/// 桌面浮窗偏好。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FloatSettings {
    /// 浮窗是否打开；默认关闭，不强行占桌面。
    pub open: bool,
    /// 浮窗左上角的 egui 逻辑点坐标；`None` 表示从未拖动过，由界面吸附主窗。
    pub position: Option<[f32; 2]>,
    /// 浮窗是否点击穿透；默认关闭，保证双击能回到主窗。
    pub passthrough: bool,
}

/// 窗口特效偏好（主窗）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EffectsSettings {
    /// 主窗是否置顶。
    pub always_on_top: bool,
    /// 主窗是否点击穿透。
    pub click_through: bool,
}

/// 动效偏好：跟随系统、强制减少、强制保留全动。
///
/// `Auto` 读系统「动画效果」开关；`On`/`Off` 是用户的显式覆盖。写盘用
/// `auto`/`on`/`off`，同时继续接受 M4.2 写出的布尔值（见 [`MotionChoice`] 的手写反序列化）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionChoice {
    /// 跟随系统。
    #[default]
    Auto,
    /// 强制减少动画。
    On,
    /// 强制保留全部动效。
    Off,
}

impl MotionChoice {
    /// 结合系统偏好得到本轮是否减少动画。
    ///
    /// 纯函数：`Auto` 完全由 `system_reduced` 决定，`On`/`Off` 忽略系统。
    pub fn effective(self, system_reduced: bool) -> bool {
        match self {
            Self::Auto => system_reduced,
            Self::On => true,
            Self::Off => false,
        }
    }
}

impl<'de> Deserialize<'de> for MotionChoice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Named(String),
            Legacy(bool),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Named(name) => match name.as_str() {
                "auto" => Ok(Self::Auto),
                "on" => Ok(Self::On),
                "off" => Ok(Self::Off),
                _ => Err(<D::Error as serde::de::Error>::custom(format!(
                    "unknown motion mode: {name}"
                ))),
            },
            // M4.2 的布尔值：true 表示用户要求减少动画，false 表示没有特别要求（跟随系统）。
            Repr::Legacy(true) => Ok(Self::On),
            Repr::Legacy(false) => Ok(Self::Auto),
        }
    }
}

/// 动效偏好。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MotionSettings {
    /// 减少动画的策略（不是最终结果，最终结果由系统偏好合成）。
    pub reduced: MotionChoice,
}

/// 持久化设置（v2 内存形态）。
///
/// `schema` 只在 JSON 信封里出现，不进入内存结构：写盘固定 `2`，读盘按它分派版本。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// 语言偏好。
    pub language: LanguageSetting,
    /// 观看窗口偏好。
    pub window: WindowSettings,
    /// 相机视角。
    pub camera: CameraSettings,
    /// 桌面浮窗。
    pub float: FloatSettings,
    /// 主窗特效。
    pub effects: EffectsSettings,
    /// 动效。
    pub motion: MotionSettings,
    /// 关闭≠退出的首次提示是否已经出现过。
    pub tray_hint_shown: bool,
    /// 首跑说明是否已经出现过。
    pub first_run_done: bool,
}

/// v1 文件形态（M4.1 及更早）：没有 `schema`，浮窗字段平铺。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct LegacyV1Settings {
    language: LanguageSetting,
    float_position: Option<[f32; 2]>,
    float_open: bool,
    float_click_through: bool,
}

/// 设置读写错误。
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// IO 失败。
    #[error("settings io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 解析失败。
    #[error("settings json error: {0}")]
    Json(#[from] serde_json::Error),
    /// 文件声明的 `schema` 版本不受支持。
    #[error("settings schema {0} is not supported")]
    UnsupportedSchema(String),
}

/// 启动设置读取结果；损坏或不可读时恢复默认值并保留警告。
#[derive(Debug)]
pub struct SettingsLoad {
    /// 可用于启动的设置。
    pub settings: Settings,
    /// 可选设置恢复警告；文件不存在不属于警告。
    pub warning: Option<SettingsError>,
}

struct StagedSettings {
    temp: PathBuf,
    target: PathBuf,
    committed: bool,
}

impl StagedSettings {
    fn commit(mut self) -> Result<(), SettingsError> {
        std::fs::rename(&self.temp, &self.target)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedSettings {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}

static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn stage(path: &Path, text: &str) -> Result<StagedSettings, SettingsError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let directory = parent.unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        SettingsError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "settings path has no file name",
        ))
    })?;
    let stamp = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = directory.join(format!(
        ".{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        stamp
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    if let Err(error) =
        std::io::Write::write_all(&mut file, text.as_bytes()).and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = std::fs::remove_file(&temp);
        return Err(SettingsError::Io(error));
    }
    drop(file);
    Ok(StagedSettings {
        temp,
        target: path.to_path_buf(),
        committed: false,
    })
}

impl Settings {
    /// 读取启动设置；文件不存在时静默使用默认值，其他失败恢复默认值并返回警告。
    pub fn load(path: &Path) -> SettingsLoad {
        let result = match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return SettingsLoad {
                    settings: Self::default(),
                    warning: None,
                };
            }
            Err(error) => Err(SettingsError::Io(error)),
        };
        match result {
            Ok(settings) => SettingsLoad {
                settings,
                warning: None,
            },
            Err(error) => SettingsLoad {
                settings: Self::default(),
                warning: Some(error),
            },
        }
    }

    /// 解析设置文本：按 `schema` 分派 v2 / v1 迁移，未知版本显式失败。
    pub fn from_json(text: &str) -> Result<Self, SettingsError> {
        let value: serde_json::Value = serde_json::from_str(text)?;
        match value.get("schema") {
            None => Self::migrate_v1(value),
            Some(schema) => match schema.as_u64() {
                Some(version) if version == u64::from(SCHEMA_V2) => Self::from_v2(value),
                _ => Err(SettingsError::UnsupportedSchema(schema.to_string())),
            },
        }
    }

    /// v2：去掉信封字段 `schema` 后按结构体解析，未知字段仍然报错。
    fn from_v2(mut value: serde_json::Value) -> Result<Self, SettingsError> {
        if let Some(object) = value.as_object_mut() {
            object.remove("schema");
        }
        Ok(serde_json::from_value(value)?)
    }

    /// v1 迁移：浮窗三字段收进 `float`，其余用默认值。
    ///
    /// 已经写过 v1 文件说明用户用过旧版本，`first_run_done` 直接置真，不再重复首跑说明；
    /// `tray_hint_shown` 保持假，因为旧版本没有这条提示。
    fn migrate_v1(value: serde_json::Value) -> Result<Self, SettingsError> {
        let legacy: LegacyV1Settings = serde_json::from_value(value)?;
        Ok(Self {
            language: legacy.language,
            window: WindowSettings::default(),
            camera: CameraSettings::default(),
            float: FloatSettings {
                open: legacy.float_open,
                position: legacy.float_position,
                passthrough: legacy.float_click_through,
            },
            effects: EffectsSettings::default(),
            motion: MotionSettings::default(),
            tray_hint_shown: false,
            first_run_done: true,
        })
    }

    /// 序列化为 v2 文本；`schema` 固定写在信封里。
    pub fn to_json(&self) -> Result<String, SettingsError> {
        let mut value = serde_json::to_value(self)?;
        if let serde_json::Value::Object(object) = &mut value {
            object.insert("schema".to_owned(), serde_json::Value::from(SCHEMA_V2));
        }
        Ok(serde_json::to_string_pretty(&value)?)
    }

    /// 通过同目录临时文件与 rename 原子写入；目录不存在时自动创建。
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let text = self.to_json()?;
        stage(path, &text)?.commit()
    }

    /// 默认设置路径：`%APPDATA%\Pinfall\settings.json` 或 `$XDG_CONFIG_HOME/pinfall/settings.json`。
    pub fn default_path() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|base| base.join("Pinfall").join("settings.json"))
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                })
                .map(|base| base.join("pinfall").join("settings.json"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pinfall-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn v2_roundtrip_in_temp_dir() {
        let dir = temp_dir("v2");
        let path = dir.join("settings.json");

        let settings = Settings {
            language: LanguageSetting::Zh,
            window: WindowSettings {
                granularity: Granularity::Week,
                end_utc: Some(
                    DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
                        .expect("时刻")
                        .with_timezone(&Utc),
                ),
            },
            camera: CameraSettings {
                lat: 31.5,
                lon: -120.25,
                zoom: 2.5,
            },
            float: FloatSettings {
                open: true,
                position: Some([320.0, 240.0]),
                passthrough: true,
            },
            effects: EffectsSettings {
                always_on_top: true,
                click_through: false,
            },
            motion: MotionSettings {
                reduced: MotionChoice::On,
            },
            tray_hint_shown: true,
            first_run_done: true,
        };
        Settings::default().save(&path).expect("保存默认设置");
        settings.save(&path).expect("替换已有设置");
        let loaded = Settings::load(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, settings);

        let missing = dir.join("absent.json");
        let loaded = Settings::load(&missing);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, Settings::default());

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn written_json_declares_schema_two_and_groups_fields() {
        let text = Settings::default().to_json().expect("序列化");
        let value: serde_json::Value = serde_json::from_str(&text).expect("合法 JSON");
        assert_eq!(value["schema"], serde_json::json!(SCHEMA_V2));
        assert!(value["window"]["granularity"].is_string());
        assert!(value["camera"].is_object());
        assert!(value["float"].is_object());
        assert!(value["effects"].is_object());
        assert!(value["motion"].is_object());
        // 平铺的 v1 字段不得再出现在 v2 文件里。
        assert!(value.get("float_position").is_none());
        assert!(value.get("float_open").is_none());
    }

    #[test]
    fn v1_settings_migrate_float_fields_into_float_group() {
        let text = "{\n  \"language\": \"zh\",\n  \"float_position\": [320.0, 240.0],\n  \
                    \"float_open\": true,\n  \"float_click_through\": true\n}";
        let settings = Settings::from_json(text).expect("v1 必须可迁移");
        assert_eq!(settings.language, LanguageSetting::Zh);
        assert_eq!(settings.float.position, Some([320.0, 240.0]));
        assert!(settings.float.open);
        assert!(settings.float.passthrough);
        assert!(settings.first_run_done, "旧版本用户不再算首跑");
        assert!(
            !settings.tray_hint_shown,
            "旧版本没有托盘提示，仍需提示一次"
        );
        assert_eq!(settings.camera, CameraSettings::default());
        assert_eq!(settings.window.granularity, Granularity::Day);
        // 迁移结果写盘即成为 v2。
        let rewritten: serde_json::Value =
            serde_json::from_str(&settings.to_json().expect("序列化")).expect("合法 JSON");
        assert_eq!(rewritten["schema"], serde_json::json!(SCHEMA_V2));
        assert_eq!(
            rewritten["float"]["position"],
            serde_json::json!([320.0, 240.0])
        );
    }

    #[test]
    fn v1_file_without_float_fields_stays_readable() {
        let settings = Settings::from_json("{\n  \"language\": \"en\"\n}").expect("v1 缺字段");
        assert_eq!(settings.language, LanguageSetting::En);
        assert_eq!(settings.float.position, None);
        assert!(!settings.float.open);
        assert!(!settings.float.passthrough);
        assert!(settings.first_run_done);
    }

    #[test]
    fn unknown_schema_is_an_explicit_error() {
        let error = Settings::from_json("{\"schema\": 3, \"language\": \"zh\"}")
            .expect_err("未知版本必须显式失败");
        assert!(matches!(error, SettingsError::UnsupportedSchema(_)));
        assert!(error.to_string().contains('3'), "{error}");

        let error = Settings::from_json("{\"schema\": \"two\"}").expect_err("非数字版本失败");
        assert!(matches!(error, SettingsError::UnsupportedSchema(_)));
    }

    #[test]
    fn malformed_json_recovers_defaults_with_warning() {
        let dir = temp_dir("malformed");
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ malformed json").expect("写入损坏设置");

        let loaded = Settings::load(&path);
        assert_eq!(loaded.settings, Settings::default());
        let warning = loaded.warning.expect("损坏设置必须产生警告");
        assert!(matches!(&warning, SettingsError::Json(_)));
        assert!(warning.to_string().contains("settings json error"));

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn unknown_v2_field_is_rejected() {
        let error = Settings::from_json("{\"schema\": 2, \"nope\": 1}").expect_err("未知字段失败");
        assert!(matches!(error, SettingsError::Json(_)));
    }

    #[test]
    fn unreadable_settings_recover_defaults_with_warning() {
        let dir = temp_dir("unreadable");
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let loaded = Settings::load(&dir);
        assert_eq!(loaded.settings, Settings::default());
        let warning = loaded.warning.expect("不可读设置必须产生警告");
        assert!(matches!(&warning, SettingsError::Io(_)));

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn interrupted_staged_save_preserves_valid_settings() {
        let dir = temp_dir("atomic");
        let path = dir.join("settings.json");
        let settings = Settings {
            language: LanguageSetting::Zh,
            ..Settings::default()
        };
        settings.save(&path).expect("保存初始设置");

        let pending = stage(&path, "{ interrupted write").expect("暂存新设置");
        let temp = pending.temp.clone();
        assert_ne!(temp, path, "临时文件必须与目标文件不同");
        drop(pending);

        assert!(!temp.exists(), "未提交临时文件必须清理");
        let loaded = Settings::load(&path);
        assert!(loaded.warning.is_none(), "原设置应保持可读");
        assert_eq!(loaded.settings, settings, "中断写入不得损坏原设置");

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn auto_resolution_prefers_system_then_english() {
        assert_eq!(LanguageSetting::Auto.resolve(Some("zh-CN")), Language::Zh);
        assert_eq!(LanguageSetting::Auto.resolve(Some("fr-FR")), Language::En);
        assert_eq!(LanguageSetting::Auto.resolve(None), Language::En);
        assert_eq!(LanguageSetting::En.resolve(Some("zh-CN")), Language::En);
    }

    #[test]
    fn motion_effective_policy_is_explicit() {
        // Auto 完全跟随系统；On/Off 是用户覆盖，系统偏好被忽略。
        assert!(MotionChoice::Auto.effective(true));
        assert!(!MotionChoice::Auto.effective(false));
        assert!(MotionChoice::On.effective(false));
        assert!(MotionChoice::On.effective(true));
        assert!(!MotionChoice::Off.effective(true));
        assert!(!MotionChoice::Off.effective(false));
        assert_eq!(MotionSettings::default().reduced, MotionChoice::Auto);
    }

    #[test]
    fn motion_choice_accepts_named_and_legacy_boolean_forms() {
        for (text, expected) in [
            (
                r#"{"schema": 2, "motion": {"reduced": "auto"}}"#,
                MotionChoice::Auto,
            ),
            (
                r#"{"schema": 2, "motion": {"reduced": "on"}}"#,
                MotionChoice::On,
            ),
            (
                r#"{"schema": 2, "motion": {"reduced": "off"}}"#,
                MotionChoice::Off,
            ),
            // M4.2 写出的布尔形态必须继续可读。
            (
                r#"{"schema": 2, "motion": {"reduced": true}}"#,
                MotionChoice::On,
            ),
            (
                r#"{"schema": 2, "motion": {"reduced": false}}"#,
                MotionChoice::Auto,
            ),
        ] {
            let settings = Settings::from_json(text).expect("动效设置必须可读");
            assert_eq!(settings.motion.reduced, expected, "{text}");
        }

        // 写盘统一成字符串，不再回写布尔值。
        let text = Settings {
            motion: MotionSettings {
                reduced: MotionChoice::Off,
            },
            ..Settings::default()
        }
        .to_json()
        .expect("序列化");
        let value: serde_json::Value = serde_json::from_str(&text).expect("合法 JSON");
        assert_eq!(value["motion"]["reduced"], serde_json::json!("off"));
    }

    #[test]
    fn unknown_motion_mode_is_rejected() {
        let error = Settings::from_json(r#"{"schema": 2, "motion": {"reduced": "sometimes"}}"#)
            .expect_err("未知动效策略必须显式失败");
        assert!(matches!(error, SettingsError::Json(_)));
        assert!(error.to_string().contains("sometimes"), "{error}");
    }
}
