//! Pinfall 平台层：托盘、窗口特效门禁与桌面能力探测（Session S7）。
//!
//! 设计边界：
//!
//! - 默认只依赖安全 API；必要的 Win32 调用集中在 `window.rs`（错误对话框、显示器
//!   工作区探测）与 `dialog.rs`（原生保存对话框），每处都带安全说明，
//! - 每个能力探测都必须给出 `Supported` 或带原因的 `Unavailable`，UI 负责翻译原因。
//! - MVP 只实现 Windows；macOS / Linux 在 `cfg` 门禁下返回明确的「未实现」桩。

pub mod capability;
pub mod dialog;
pub mod error;
pub mod tray;
pub mod window;

pub use capability::{
    Capability, DesktopCapabilities, PlatformSupport, UnavailableReason, system_locale,
};
pub use dialog::save_file;
pub use error::{PlatformError, Result, TrayError};
pub use tray::{Tray, TrayCommand, TrayLabels};
#[cfg(target_os = "windows")]
pub use window::show_error_dialog;
pub use window::{Downgrade, EffectKind, EffectPlan, WindowEffects, work_area_for_point};
