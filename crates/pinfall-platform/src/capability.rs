//! 桌面能力探测：托盘与窗口特效。
//!
//! 约定：探测必须给出**明确结论**——要么 `Supported`，要么
//! `Unavailable(原因)`。不允许用「看起来可以」代替探测，也不允许静默失败。
//! MVP 只在 Windows 上给出真实探测；其他平台返回 `PlatformNotImplemented` 桩。

/// 当前平台的支持级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformSupport {
    /// Windows：MVP 完整实现。
    Windows,
    /// 其他平台：能力桩，编译期由 `cfg` 门禁隔离。
    Unsupported(&'static str),
}

impl PlatformSupport {
    /// 是否为 MVP 支持的 Windows 平台。
    pub fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    /// 平台名称，用于诊断与 i18n 映射。
    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Unsupported(name) => name,
        }
    }
}

/// 能力不可用的结构化原因，由 UI 层翻译成用户语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    /// 当前平台尚未实现该能力（macOS / Linux 桩）。
    PlatformNotImplemented,
    /// 需要运行时创建的资源还没被创建，探测阶段不能声称可用。
    ///
    /// 托盘属于这一类：`TrayIcon` 能不能建出来只有创建那一刻才知道，启动探测
    /// 必须先报「未探测」，由 app 用真实创建结果回填。
    NotProbed,
    /// 运行时创建失败（例如本次会话没有通知区域）。
    TrayCreationFailed,
}

/// 单个能力的探测结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// 能力可用。
    Supported,
    /// 能力被禁用，并附带明确原因。
    Unavailable(UnavailableReason),
}

impl Capability {
    /// 是否可用。
    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }
}

/// 桌面能力的完整探测快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopCapabilities {
    /// 平台支持级别。
    pub platform: PlatformSupport,
    /// 系统托盘。
    pub tray: Capability,
    /// 窗口置顶。
    pub always_on_top: Capability,
    /// 点击穿透。
    pub click_through: Capability,
}

impl DesktopCapabilities {
    /// 探测当前系统。
    pub fn probe() -> Self {
        imp::probe()
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{Capability, DesktopCapabilities, PlatformSupport, UnavailableReason};

    /// Windows 探测：置顶与点击穿透由 eframe 视口命令保证，可以直接报可用；
    /// 托盘必须等 `TrayIcon` 真正建出来，这里只能报「未探测」。
    pub(super) fn probe() -> DesktopCapabilities {
        DesktopCapabilities {
            platform: PlatformSupport::Windows,
            tray: Capability::Unavailable(UnavailableReason::NotProbed),
            always_on_top: Capability::Supported,
            click_through: Capability::Supported,
        }
    }

    /// 系统区域名（例如 `zh-CN`），优先读取 Windows 的 LocaleName。
    pub(super) fn system_locale() -> Option<String> {
        windows_locale().or_else(env_locale)
    }

    fn windows_locale() -> Option<String> {
        use std::os::windows::process::CommandExt;

        /// 不弹出控制台窗口。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let output = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Control Panel\International",
                "/v",
                "LocaleName",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        parse_locale_name(&text)
    }

    fn env_locale() -> Option<String> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
    }

    /// 从 `reg query` 输出中提取 `LocaleName` 的值。
    pub(crate) fn parse_locale_name(text: &str) -> Option<String> {
        text.lines().find_map(|line| {
            let mut parts = line.split_whitespace();
            let key = parts.next()?;
            if !key.eq_ignore_ascii_case("LocaleName") {
                return None;
            }
            parts.last().map(str::to_owned)
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::{Capability, DesktopCapabilities, PlatformSupport, UnavailableReason};

    const OS: &str = std::env::consts::OS;

    /// 非 Windows：能力桩，全部明确标记为「未实现」。
    pub(super) fn probe() -> DesktopCapabilities {
        let unavailable = Capability::Unavailable(UnavailableReason::PlatformNotImplemented);
        DesktopCapabilities {
            platform: PlatformSupport::Unsupported(OS),
            tray: unavailable,
            always_on_top: unavailable,
            click_through: unavailable,
        }
    }

    pub(super) fn system_locale() -> Option<String> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
    }
}

/// 当前系统区域名，例如 `zh-CN`；无法探测时返回 `None`，由 UI 选择默认语言。
pub fn system_locale() -> Option<String> {
    imp::system_locale()
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn real_probe_never_guesses_silently() {
        let caps = DesktopCapabilities::probe();
        assert_eq!(caps.platform, PlatformSupport::Windows);
        // 托盘只有在 `TrayIcon` 建出来之后才算可用：探测阶段必须报未探测。
        assert_eq!(
            caps.tray,
            Capability::Unavailable(UnavailableReason::NotProbed)
        );
        assert_eq!(caps.always_on_top, Capability::Supported);
        assert_eq!(caps.click_through, Capability::Supported);
    }

    #[test]
    fn locale_parser_reads_registry_output() {
        let sample = "\r\nHKEY_CURRENT_USER\\Control Panel\\International\r\n    LocaleName    REG_SZ    zh-CN\r\n\r\n";
        assert_eq!(imp::parse_locale_name(sample).as_deref(), Some("zh-CN"));
        assert_eq!(imp::parse_locale_name(""), None);
    }
}
