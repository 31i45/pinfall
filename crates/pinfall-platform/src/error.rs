//! 平台层错误：托盘等系统能力失败必须显式返回，不得静默忽略。

/// 托盘或系统菜单初始化失败。
#[derive(Debug, thiserror::Error)]
pub enum TrayError {
    /// 托盘后端不可用（例如桌面会话没有通知区域）。
    #[error("system tray backend unavailable: {0}")]
    Backend(String),
    /// 菜单项构造失败。
    #[error("tray menu construction failed: {0}")]
    Menu(String),
}

/// 平台层结果类型。
pub type Result<T> = std::result::Result<T, TrayError>;

/// 原生文件对话框失败。
///
/// 用户取消不是错误（返回 `Ok(None)`）；这里只承载「对话框用不了」的失败，
/// 调用方必须把原因显示给用户，而不是静默当作取消。
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// COM 初始化、对话框创建或结果读取失败（保存）。
    #[error("save dialog failed: {0}")]
    SaveDialog(String),
    /// COM 初始化、对话框创建或结果读取失败（打开）。
    #[error("open dialog failed: {0}")]
    OpenDialog(String),
    /// 当前平台没有原生文件对话框实现。
    #[error("native file dialog is not implemented on this platform")]
    Unsupported,
}
