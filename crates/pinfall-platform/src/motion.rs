//! 系统动效偏好：Windows「在窗口中显示动画效果」开关。
//!
//! 只回答一个问题——**系统是否要求减少动画**。策略（自动/强制开/强制关）在 app 侧
//! 组合，平台层不缓存、不监听设置变化：每次判定都重新查询，用户改完系统设置后
//! 下一次启动即生效。
//!
//! 非 Windows 返回 `false`（不减少），这是桩，不代表已经读过任何系统设置。

/// 系统是否要求减少动画。
///
/// Windows 读取 `SPI_GETCLIENTAREAANIMATION`：返回值为 0 表示关闭了动画效果。
/// 查询失败时返回 `false`——宁可保留动效，也不因为一次系统调用失败把界面锁死成静止。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    // Win32 的 `BOOL` 是 4 字节整数：TRUE 表示动画开启，FALSE 表示用户关闭了动画。
    let mut animations_enabled: i32 = 0;
    let parameter = Some(&mut animations_enabled as *mut i32 as *mut core::ffi::c_void);
    // SAFETY：`parameter` 指向本栈帧内的 `i32`，`SPI_GETCLIENTAREAANIMATION` 只写入一个
    // `BOOL`（4 字节），不会越界；`pvparam` 的生命周期覆盖整段同步调用。
    let queried = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            parameter,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    match queried {
        Ok(()) => animations_enabled == 0,
        // 平台层不依赖日志框架；查询失败就按「不减少」处理，由 app 记录启动期环境。
        Err(_) => false,
    }
}

/// 非 Windows：没有读取系统动画偏好的实现，固定返回 `false`。
#[cfg(not(target_os = "windows"))]
pub fn reduced_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unsupported_platform_never_claims_reduced_motion() {
        assert!(!reduced_motion());
    }
}
