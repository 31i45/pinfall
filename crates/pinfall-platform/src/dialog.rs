//! 原生文件对话框：桌面端选择导出目标位置与本地库。
//!
//! 只用现有 `windows` crate 的 `IFileSaveDialog`/`IFileOpenDialog` 与 COM，不引入 `rfd`
//! 等额外依赖，也不通过外部进程代理。不安全代码只出现在本模块，且每处都说明所有权
//! 与释放时机。

use std::path::PathBuf;

use crate::error::PlatformError;

/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`：用户在对话框里取消。
#[cfg(target_os = "windows")]
const CANCELLED: i32 = 0x8007_04C7_u32 as i32;

/// 文件类型过滤器的显示名与通配符；没有扩展名时不加过滤器。
#[cfg(any(target_os = "windows", test))]
fn filter_spec(filter_name: &str, extension: &str) -> Option<(String, String)> {
    let extension = extension.trim_start_matches('.');
    if extension.is_empty() {
        return None;
    }
    Some((filter_name.to_owned(), format!("*.{extension}")))
}

/// 打开对话框的多扩展名过滤器：`["sqlite", "db"]` → `*.sqlite;*.db`。
///
/// 本地库与快照同时可选的场景必须一次列全，否则用户会在文件列表里看不到合法文件。
#[cfg(any(target_os = "windows", test))]
fn open_filter_spec(filter_name: &str, patterns: &[&str]) -> Option<(String, String)> {
    let mut combined: Vec<String> = patterns
        .iter()
        .map(|pattern| {
            pattern
                .trim()
                .trim_start_matches('*')
                .trim_start_matches('.')
        })
        .filter(|pattern| !pattern.is_empty())
        .map(|pattern| format!("*.{pattern}"))
        .collect();
    combined.dedup();
    if combined.is_empty() {
        return None;
    }
    Some((filter_name.to_owned(), combined.join(";")))
}

/// 对话框入参（`'a` 指向调用方持有的、以 NUL 结尾的宽字符串）。
#[cfg(target_os = "windows")]
struct ShowArgs<'a> {
    owner: Option<windows::Win32::Foundation::HWND>,
    title: &'a [u16],
    default_name: &'a [u16],
    extension: &'a [u16],
    filter: Option<(&'a [u16], &'a [u16])>,
}

/// 弹出并读取 `IFileSaveDialog`。
///
/// 生命周期：入参宽字符串由 `save_file` 的栈帧持有，覆盖整个同步调用；
/// 对话框与 `IShellItem` 在函数返回时由 Rust 析构（即 COM `Release`）；
/// `GetDisplayName` 返回的 PWSTR 由 `CoTaskMemFree` 恰好释放一次。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
unsafe fn show_dialog(args: ShowArgs<'_>) -> Result<Option<PathBuf>, PlatformError> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, IFileSaveDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{GUID, IUnknown, PCWSTR};

    /// `CLSID_FileSaveDialog`；当前 `windows` 版本不导出该常量，按其定义构造。
    const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xC0B4_E2F3_BA21_4773_8DBA_335E_C946_EB8B);

    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(
            &CLSID_FILE_SAVE_DIALOG,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        if !args.title.is_empty() {
            dialog
                .SetTitle(PCWSTR(args.title.as_ptr()))
                .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        }
        if let Some((name, pattern)) = args.filter {
            let spec = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(pattern.as_ptr()),
            }];
            dialog
                .SetFileTypes(&spec)
                .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        }
        if !args.default_name.is_empty() {
            dialog
                .SetFileName(PCWSTR(args.default_name.as_ptr()))
                .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        }
        if !args.extension.is_empty() {
            dialog
                .SetDefaultExtension(PCWSTR(args.extension.as_ptr()))
                .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        }
        dialog
            .SetOptions(FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM)
            .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;

        if let Err(error) = dialog.Show(args.owner) {
            if error.code().0 == CANCELLED {
                return Ok(None);
            }
            return Err(PlatformError::SaveDialog(error.to_string()));
        }

        let item = dialog
            .GetResult()
            .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        let raw = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|error| PlatformError::SaveDialog(error.to_string()))?;
        if raw.0.is_null() {
            return Err(PlatformError::SaveDialog(
                "dialog returned an empty path".to_owned(),
            ));
        }
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        let text = text
            .map_err(|error| PlatformError::SaveDialog(format!("path is not UTF-16: {error}")))?;
        Ok(Some(PathBuf::from(text)))
    }
}

/// 弹出原生保存对话框；用户取消返回 `Ok(None)`，不写任何文件。
///
/// `owner` 是主窗原生句柄（Windows 为 HWND 数值），用于让对话框保持模态；
/// `default_name` 是预填文件名，`filter_name`/`extension` 组成文件类型过滤器，
/// `extension` 同时作为默认扩展名。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn save_file(
    owner: Option<isize>,
    default_name: &str,
    filter_name: &str,
    extension: &str,
) -> Result<Option<PathBuf>, PlatformError> {
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let default_name_w = wide(default_name);
    let title_w = wide(filter_name);
    let extension_w = wide(extension.trim_start_matches('.'));
    let filter = filter_spec(filter_name, extension);
    let (filter_name_w, filter_pattern_w) = match &filter {
        Some((name, pattern)) => (wide(name), wide(pattern)),
        None => (Vec::new(), Vec::new()),
    };
    let filter = (!filter_name_w.is_empty()).then_some((&filter_name_w[..], &filter_pattern_w[..]));

    // SAFETY：宽字符串在本函数栈帧内，覆盖整段同步对话框调用；COM 单元只在本函数补齐，
    // 并且仅当本函数初始化成功时才配对 CoUninitialize（RPC_E_CHANGED_MODE 表示线程
    // 已在别的单元，不能在这里反初始化，但对话框仍可正常弹出）。
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let needs_uninitialize = if initialized.is_ok() {
            true
        } else if initialized == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(PlatformError::SaveDialog(format!(
                "CoInitializeEx failed: {}",
                initialized.message()
            )));
        };

        let outcome = show_dialog(ShowArgs {
            owner: owner.map(|raw| HWND(raw as *mut core::ffi::c_void)),
            title: &title_w,
            default_name: &default_name_w,
            extension: &extension_w,
            filter,
        });

        if needs_uninitialize {
            CoUninitialize();
        }
        outcome
    }
}

/// 打开对话框入参（`'a` 指向调用方持有的、以 NUL 结尾的宽字符串）。
#[cfg(target_os = "windows")]
struct OpenArgs<'a> {
    owner: Option<windows::Win32::Foundation::HWND>,
    title: &'a [u16],
    filter: Option<(&'a [u16], &'a [u16])>,
}

/// 弹出并读取 `IFileOpenDialog`。
///
/// 生命周期：入参宽字符串由 `open_file` 的栈帧持有，覆盖整个同步调用；对话框与
/// `IShellItem` 在函数返回时由 Rust 析构（即 COM `Release`）；`GetDisplayName` 返回的
/// PWSTR 由 `CoTaskMemFree` 恰好释放一次。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
unsafe fn show_open_dialog(args: OpenArgs<'_>) -> Result<Option<PathBuf>, PlatformError> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{GUID, IUnknown, PCWSTR};

    /// `CLSID_FileOpenDialog`；当前 `windows` 版本不导出该常量，按其定义构造。
    const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C_5A9C_E88A_4DDE_A5A1_60F8_2A20_AEF7);

    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;
        if !args.title.is_empty() {
            dialog
                .SetTitle(PCWSTR(args.title.as_ptr()))
                .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;
        }
        if let Some((name, pattern)) = args.filter {
            let spec = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(pattern.as_ptr()),
            }];
            dialog
                .SetFileTypes(&spec)
                .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;
        }
        dialog
            .SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
            .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;

        if let Err(error) = dialog.Show(args.owner) {
            if error.code().0 == CANCELLED {
                return Ok(None);
            }
            return Err(PlatformError::OpenDialog(error.to_string()));
        }

        let item = dialog
            .GetResult()
            .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;
        let raw = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|error| PlatformError::OpenDialog(error.to_string()))?;
        if raw.0.is_null() {
            return Err(PlatformError::OpenDialog(
                "dialog returned an empty path".to_owned(),
            ));
        }
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        let text = text
            .map_err(|error| PlatformError::OpenDialog(format!("path is not UTF-16: {error}")))?;
        Ok(Some(PathBuf::from(text)))
    }
}

/// 弹出原生打开对话框；用户取消返回 `Ok(None)`，不写任何文件。
///
/// `patterns` 是一个或多个扩展名（不带点），例如 `&["sqlite", "db", "json"]`；
/// 为空时不加类型过滤器。`owner` 是主窗原生句柄（Windows 为 HWND 数值），
/// 传 `None` 时对话框不绑定父窗口，仍可正常弹出。
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn open_file(
    owner: Option<isize>,
    title: &str,
    filter_name: &str,
    patterns: &[&str],
) -> Result<Option<PathBuf>, PlatformError> {
    use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let title_w = wide(title);
    let filter = open_filter_spec(filter_name, patterns);
    let (filter_name_w, filter_pattern_w) = match &filter {
        Some((name, pattern)) => (wide(name), wide(pattern)),
        None => (Vec::new(), Vec::new()),
    };
    let filter = (!filter_name_w.is_empty()).then_some((&filter_name_w[..], &filter_pattern_w[..]));

    // SAFETY：宽字符串在本函数栈帧内，覆盖整段同步对话框调用；COM 单元只在本函数补齐，
    // 并且仅当本函数初始化成功时才配对 CoUninitialize（RPC_E_CHANGED_MODE 表示线程
    // 已在别的单元，不能在这里反初始化，但对话框仍可正常弹出）。
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let needs_uninitialize = if initialized.is_ok() {
            true
        } else if initialized == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(PlatformError::OpenDialog(format!(
                "CoInitializeEx failed: {}",
                initialized.message()
            )));
        };

        let outcome = show_open_dialog(OpenArgs {
            owner: owner.map(|raw| HWND(raw as *mut core::ffi::c_void)),
            title: &title_w,
            filter,
        });

        if needs_uninitialize {
            CoUninitialize();
        }
        outcome
    }
}

/// 非 Windows：没有原生打开对话框，显式返回不支持。
#[cfg(not(target_os = "windows"))]
pub fn open_file(
    _owner: Option<isize>,
    _title: &str,
    _filter_name: &str,
    _patterns: &[&str],
) -> Result<Option<PathBuf>, PlatformError> {
    Err(PlatformError::Unsupported)
}

/// 非 Windows：没有原生保存对话框，显式返回不支持。
#[cfg(not(target_os = "windows"))]
pub fn save_file(
    _owner: Option<isize>,
    _default_name: &str,
    _filter_name: &str,
    _extension: &str,
) -> Result<Option<PathBuf>, PlatformError> {
    Err(PlatformError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_spec_requires_an_extension() {
        assert_eq!(
            filter_spec("JSON", "json"),
            Some(("JSON".to_owned(), "*.json".to_owned()))
        );
        assert_eq!(
            filter_spec("PNG", ".png"),
            Some(("PNG".to_owned(), "*.png".to_owned()))
        );
        assert_eq!(filter_spec("JSON", ""), None);
        assert_eq!(filter_spec("JSON", "."), None);
    }

    #[test]
    fn open_filter_spec_lists_every_extension() {
        assert_eq!(
            open_filter_spec("Pinfall library", &["sqlite", "db", ".json"]),
            Some((
                "Pinfall library".to_owned(),
                "*.sqlite;*.db;*.json".to_owned()
            ))
        );
        assert_eq!(
            open_filter_spec("X", &["sqlite", "sqlite"]),
            Some(("X".to_owned(), "*.sqlite".to_owned()))
        );
        assert_eq!(open_filter_spec("X", &[]), None);
        assert_eq!(open_filter_spec("X", &["", "."]), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn cancellation_is_not_reported_as_a_failure() {
        // 这条错误码就是 Show 在用户点「取消」时返回的 HRESULT。
        let cancelled = windows::core::Error::from_hresult(windows::core::HRESULT(CANCELLED));
        assert_eq!(cancelled.code().0, CANCELLED);
        // 其它失败码不得被当成取消。
        let failed =
            windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005_u32 as i32));
        assert_ne!(failed.code().0, CANCELLED);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unsupported_platform_reports_explicitly() {
        assert!(matches!(
            save_file(None, "a.json", "JSON", "json"),
            Err(PlatformError::Unsupported)
        ));
        assert!(matches!(
            open_file(None, "open", "Pinfall library", &["sqlite", "db"]),
            Err(PlatformError::Unsupported)
        ));
    }
}
