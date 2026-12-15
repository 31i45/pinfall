//! 轻量设置持久化：只保存用户明确选择过的项，默认值不落盘。
//!
//! 不依赖 eframe 的 `persistence` feature（契约未启用），使用平台标准的用户配置
//! 目录 + JSON 文件。启动读取失败会恢复默认值并返回警告，保存失败必须显式返回错误，
//! 由界面提示。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;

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

/// 持久化设置。
///
/// 新增字段一律通过容器级 `serde(default)` 向后兼容：旧版本只写了 `language` 的文件
/// 仍可读取，缺省字段回落为默认值。设置 v2 的统一迁移留到 M4.2。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// 语言偏好。
    pub language: LanguageSetting,
    /// 浮窗左上角的 egui 逻辑点坐标；`None` 表示从未拖动过，由界面吸附主窗。
    pub float_position: Option<[f32; 2]>,
    /// 浮窗是否打开；默认关闭，不强行占桌面。
    pub float_open: bool,
    /// 浮窗是否点击穿透；默认关闭，保证双击能回到主窗。
    pub float_click_through: bool,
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
            Ok(text) => serde_json::from_str(&text).map_err(SettingsError::Json),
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

    /// 通过同目录临时文件与 rename 原子写入；目录不存在时自动创建。
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let text = serde_json::to_string_pretty(self)?;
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

    #[test]
    fn roundtrip_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("pinfall-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let _ = std::fs::remove_dir_all(&dir);

        let settings = Settings {
            language: LanguageSetting::Zh,
            float_position: Some([320.0, 240.0]),
            float_open: true,
            float_click_through: true,
        };
        Settings::default().save(&path).expect("保存默认设置");
        settings.save(&path).expect("替换已有设置");
        let loaded = Settings::load(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, settings);
        assert_eq!(loaded.settings.float_position, Some([320.0, 240.0]));
        assert!(loaded.settings.float_open);
        assert!(loaded.settings.float_click_through);

        let missing = dir.join("absent.json");
        let loaded = Settings::load(&missing);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, Settings::default());

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn malformed_json_recovers_defaults_with_warning() {
        let dir =
            std::env::temp_dir().join(format!("pinfall-settings-malformed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
    fn unreadable_settings_recover_defaults_with_warning() {
        let dir = std::env::temp_dir().join(format!(
            "pinfall-settings-unreadable-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let loaded = Settings::load(&dir);
        assert_eq!(loaded.settings, Settings::default());
        let warning = loaded.warning.expect("不可读设置必须产生警告");
        assert!(matches!(&warning, SettingsError::Io(_)));

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn interrupted_staged_save_preserves_valid_settings() {
        let dir =
            std::env::temp_dir().join(format!("pinfall-settings-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let settings = Settings {
            language: LanguageSetting::Zh,
            float_position: None,
            float_open: false,
            float_click_through: false,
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
    fn legacy_settings_without_float_position_stay_readable() {
        let dir =
            std::env::temp_dir().join(format!("pinfall-settings-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("settings.json");
        // 旧版本只写了 language；缺省的 float_position 必须回落为 None 而不是解析失败。
        std::fs::write(&path, "{\n  \"language\": \"zh\"\n}").expect("写入旧版设置");

        let loaded = Settings::load(&path);
        assert!(loaded.warning.is_none(), "旧版设置不得触发警告");
        assert_eq!(loaded.settings.language, LanguageSetting::Zh);
        assert_eq!(loaded.settings.float_position, None);
        // 旧文件没有浮窗字段：必须回落为「关闭、不穿透」，而不是解析失败。
        assert!(!loaded.settings.float_open);
        assert!(!loaded.settings.float_click_through);

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
    }

    #[test]
    fn auto_resolution_prefers_system_then_english() {
        assert_eq!(LanguageSetting::Auto.resolve(Some("zh-CN")), Language::Zh);
        assert_eq!(LanguageSetting::Auto.resolve(Some("fr-FR")), Language::En);
        assert_eq!(LanguageSetting::Auto.resolve(None), Language::En);
        assert_eq!(LanguageSetting::En.resolve(Some("zh-CN")), Language::En);
    }
}
