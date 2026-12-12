//! 窗口特效策略。
//!
//! 平台层负责**决策**：根据能力探测结果，把请求的特效裁剪成可执行的集合，并把
//! 被禁用的项连同原因返回给 UI。置顶与点击穿透由 app 通过 eframe 的跨平台视口
//! 命令执行，因此本模块不直接改写任何窗口样式。

use crate::capability::{Capability, DesktopCapabilities, UnavailableReason};

/// 窗口特效的期望状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowEffects {
    /// 置顶。
    pub always_on_top: bool,
    /// 点击穿透。
    pub click_through: bool,
}

/// 单个被降级（禁用）的特效。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Downgrade {
    /// 特效种类。
    pub effect: EffectKind,
    /// 禁用原因。
    pub reason: UnavailableReason,
}

/// 特效种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    /// 置顶。
    AlwaysOnTop,
    /// 点击穿透。
    ClickThrough,
}

/// 裁剪后的可执行特效集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectPlan {
    /// 实际生效的特效。
    pub applied: WindowEffects,
    /// 被禁用的特效与原因。
    pub downgrades: Vec<Downgrade>,
}

impl WindowEffects {
    /// 按能力探测结果裁剪特效；任何被禁用的项都必须保留原因。
    pub fn resolve(self, caps: &DesktopCapabilities) -> EffectPlan {
        let mut applied = WindowEffects::default();
        let mut downgrades = Vec::new();

        gating(
            self.always_on_top,
            caps.always_on_top,
            EffectKind::AlwaysOnTop,
            |value| applied.always_on_top = value,
            &mut downgrades,
        );
        gating(
            self.click_through,
            caps.click_through,
            EffectKind::ClickThrough,
            |value| applied.click_through = value,
            &mut downgrades,
        );

        EffectPlan {
            applied,
            downgrades,
        }
    }
}

fn gating(
    requested: bool,
    capability: Capability,
    effect: EffectKind,
    mut apply: impl FnMut(bool),
    downgrades: &mut Vec<Downgrade>,
) {
    if !requested {
        return;
    }
    match capability {
        Capability::Supported => apply(true),
        Capability::Unavailable(reason) => downgrades.push(Downgrade { effect, reason }),
    }
}

/// 在桌面启动失败时显示系统错误对话框；调用方仍需保留 stderr 日志。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn show_error_dialog(title: &str, message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    // SAFETY：两个宽字符串均以 NUL 结尾，并在同步调用期间保持有效。
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// 包含 `(x, y)` 的最近显示器工作区（物理像素）：`[left, top, right, bottom]`。
///
/// `MONITOR_DEFAULTTONEAREST` 保证点落在所有显示器之外（显示器被移除、分辨率变小）时
/// 也返回距离最近的那块，调用方据此夹取就把窗口留在可见区域。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn work_area_for_point(x: i32, y: i32) -> Option<[i32; 4]> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };

    // SAFETY：`MonitorFromPoint` 只读取两个 i32 坐标，不涉及任何指针；`GetMonitorInfoW`
    // 写入调用方栈上拥有、`cbSize` 已按结构体大小填好的 `MONITORINFO`，因此不存在越界写入，
    // 返回句柄在使用期间保持有效（系统显示器句柄不会在此调用内失效）。
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if monitor.0.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let work = info.rcWork;
        Some([work.left, work.top, work.right, work.bottom])
    }
}

/// 非 Windows：没有显示器工作区概念，返回 `None`，由调用方退回吸附主窗。
#[cfg(not(target_os = "windows"))]
pub fn work_area_for_point(_x: i32, _y: i32) -> Option<[i32; 4]> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::PlatformSupport;

    fn caps(click_through: Capability) -> DesktopCapabilities {
        DesktopCapabilities {
            platform: PlatformSupport::Windows,
            tray: Capability::Supported,
            always_on_top: Capability::Supported,
            click_through,
        }
    }

    #[test]
    fn unsupported_effect_is_disabled_with_reason() {
        let request = WindowEffects {
            always_on_top: true,
            click_through: true,
        };
        let plan = request.resolve(&caps(Capability::Unavailable(
            UnavailableReason::PlatformNotImplemented,
        )));
        assert!(plan.applied.always_on_top);
        assert!(!plan.applied.click_through);
        assert_eq!(plan.downgrades.len(), 1);
        assert_eq!(plan.downgrades[0].effect, EffectKind::ClickThrough);
        assert_eq!(
            plan.downgrades[0].reason,
            UnavailableReason::PlatformNotImplemented
        );
    }

    #[test]
    fn supported_effects_pass_through() {
        let request = WindowEffects {
            always_on_top: true,
            click_through: true,
        };
        let plan = request.resolve(&caps(Capability::Supported));
        assert_eq!(plan.applied, request);
        assert!(plan.downgrades.is_empty());
    }

    #[test]
    fn unrequested_effects_stay_disabled() {
        let plan = WindowEffects::default().resolve(&caps(Capability::Supported));
        assert_eq!(plan.applied, WindowEffects::default());
        assert!(plan.downgrades.is_empty());
    }

    #[test]
    fn work_area_probe_never_panics() {
        // 不假设显示器数量与坐标：只要求任意点（含远离所有显示器的点）都安全返回，
        // 且拿到工作区时必须是非空矩形。
        for (x, y) in [(0, 0), (-40_000, -40_000), (40_000, 40_000)] {
            if let Some([left, top, right, bottom]) = work_area_for_point(x, y) {
                assert!(
                    right > left && bottom > top,
                    "工作区必须是非空矩形：{left},{top},{right},{bottom}"
                );
            }
        }
    }
}
