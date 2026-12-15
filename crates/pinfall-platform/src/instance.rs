//! 单实例：Windows 命名互斥量 + 激活已有主窗。
//!
//! 常驻桌面应用重复启动会得到两个托盘图标、两条采集子进程和两份设置写盘；
//! 这里用会话级命名互斥量判定主实例，第二个实例把已有主窗提到前台后退出。
//!
//! 约定：
//!
//! - 互斥量只保证**同一登录会话**内唯一（`Local\` 前缀），多用户/多会话互不影响，
//!   这是桌面应用的期望语义，不是全局锁。
//! - 互斥量创建失败不阻止应用启动：此时按主实例继续跑，并把原因交给调用方记录，
//!   宁可重复启动，也不能因为一个句柄拿不到就把用户挡在门外。
//! - 只有 Windows 有真实实现；其他平台返回主实例桩，保证 Linux 可编译，
//!   但**不提供互斥保证**（Windows 之外未验证）。

/// 会话级互斥量名；`Local\` 前缀把作用域限制在当前登录会话。
pub const MUTEX_NAME: &str = "Local\\Pinfall.SingleInstance";

/// 跨进程可见的主窗标题（宽字符不含结尾 NUL）。
///
/// 与 `assets/i18n/*.json` 的 `app.title` 保持一致：标题是 `FindWindowW` 的匹配键，
/// 改动任何一侧都必须同步，app 侧有测试守着这条约定。
pub const WINDOW_TITLE: &str = "Pinfall";

/// 第二个实例等待主窗出现的重试次数与间隔。
#[cfg(target_os = "windows")]
const ACTIVATE_ATTEMPTS: usize = 10;
#[cfg(target_os = "windows")]
const ACTIVATE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// 启动结果。
pub enum Instance {
    /// 主实例：持有互斥量句柄直到进程退出。
    Primary(InstanceGuard),
    /// 已有实例在运行：主窗已被尝试激活，调用方应立即退出。
    Secondary,
}

impl Instance {
    /// 互斥量创建失败等非致命问题的诊断信息；`None` 表示一切正常。
    pub fn warning(&self) -> Option<&str> {
        match self {
            Self::Primary(guard) => guard.warning.as_deref(),
            Self::Secondary => None,
        }
    }
}

/// 主实例的互斥量句柄；析构时释放。
pub struct InstanceGuard {
    #[cfg(target_os = "windows")]
    handle: Option<windows::Win32::Foundation::HANDLE>,
    warning: Option<String>,
}

#[cfg(target_os = "windows")]
impl Drop for InstanceGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY：句柄只可能来自 `CreateMutexW` 的成功返回，且这里只释放一次
            // （`take` 之后不再持有）；`CloseHandle` 失败没有可执行的补救动作。
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
        }
    }
}

/// 获取单实例。互斥量不可用时按主实例启动，并通过 [`Instance::warning`] 报告原因。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn acquire(title: &str) -> Instance {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::PCWSTR;

    let name: Vec<u16> = MUTEX_NAME.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();

    // SAFETY：两个宽字符串都以 NUL 结尾，且在整段同步调用期间由本栈帧持有；
    // `CreateMutexW` 只读取名字，不接管指针。返回的句柄拥有所有权，交给 `InstanceGuard`
    // 在退出时释放；若判定为第二实例则立即关闭，避免句柄泄漏。
    unsafe {
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = windows::Win32::Foundation::CloseHandle(handle);
                    activate(&title);
                    Instance::Secondary
                } else {
                    Instance::Primary(InstanceGuard {
                        handle: Some(handle),
                        warning: None,
                    })
                }
            }
            Err(error) => Instance::Primary(InstanceGuard {
                handle: None,
                warning: Some(format!("single-instance mutex unavailable: {error}")),
            }),
        }
    }
}

/// 找到标题为 `title` 的主窗并还原到前台；找不到时最多重试 10 次、每次 100ms。
///
/// 重试是必要的：主实例可能刚拿到互斥量、窗口还没创建，第二实例此刻直接放弃
/// 就会出现「双击没反应」。返回是否成功激活。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn activate(title: &[u16]) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::PCWSTR;

    for attempt in 0..ACTIVATE_ATTEMPTS {
        // SAFETY：标题以 NUL 结尾且在本函数栈帧内保持有效；`FindWindowW` 只读字符串，
        // 返回的窗口句柄在本进程生命周期内有效（窗口属于同会话的另一个进程）。
        let found = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) };
        if let Ok(hwnd) = found {
            // SAFETY：同上，`hwnd` 来自 `FindWindowW` 的有效返回；`ShowWindow` 与
            // `SetForegroundWindow` 只读取句柄，不涉及所有权转移。
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return true;
        }
        if attempt + 1 < ACTIVATE_ATTEMPTS {
            std::thread::sleep(ACTIVATE_INTERVAL);
        }
    }
    false
}

/// 非 Windows：没有命名互斥量实现，始终按主实例启动（不做互斥，也不激活窗口）。
///
/// 这是明确的桩：Linux/macOS 上重复启动仍会出现多个窗口，行为未验证，
/// 不要把它当成「单实例已支持」。
#[cfg(not(target_os = "windows"))]
pub fn acquire(_title: &str) -> Instance {
    Instance::Primary(InstanceGuard { warning: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_name_is_session_scoped_and_stable() {
        assert!(MUTEX_NAME.starts_with("Local\\"), "必须是会话级命名对象");
        assert_eq!(MUTEX_NAME, "Local\\Pinfall.SingleInstance");
        assert_eq!(WINDOW_TITLE, "Pinfall");
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn stub_reports_primary_without_warning() {
        let instance = acquire(WINDOW_TITLE);
        assert!(matches!(instance, Instance::Primary(_)));
        assert!(instance.warning().is_none());
    }
}
