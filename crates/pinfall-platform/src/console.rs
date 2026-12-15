//! 控制台附着：GUI 子系统进程以 CLI 身份运行时，把输出接回父终端。
//!
//! 发布包只有一个 GUI 子系统的 `pinfall-app.exe`，它同时承担 CLI。从 cmd/PowerShell
//! 直接调用时，进程没有控制台，`println!`/`eprintln!` 会静默丢失；`AttachConsole`
//! 把当前进程接到父进程的控制台，让终端能看到输出。
//!
//! 约定：附着失败不是错误——父进程用管道捕获输出时本来就不需要控制台，
//! 这时继续写 stdout/stderr 即可，因此本函数只返回是否附着成功，不返回错误。

/// 把当前进程附着到父进程的控制台；成功（或本来就有控制台）返回 `true`。
///
/// 必须在使用 stdout/stderr **之前**调用：Rust 的 stdio 句柄在首次使用时才绑定。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn attach_parent_console() -> bool {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

    // SAFETY：`AttachConsole` 只接收一个进程 id 常量，不涉及任何指针或所有权；
    // `ATTACH_PARENT_PROCESS` 表示「父进程的控制台」，失败（没有控制台）时返回错误，
    // 由调用方忽略。
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS).is_ok() }
}

/// 非 Windows：进程本来就和调用它的终端共用标准流，不需要附着，返回 `false`。
#[cfg(not(target_os = "windows"))]
pub fn attach_parent_console() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unsupported_platform_reports_no_attach() {
        // 非 Windows 不做任何事：CLI 输出直接走继承的 stdout/stderr。
        assert!(!attach_parent_console());
    }
}
