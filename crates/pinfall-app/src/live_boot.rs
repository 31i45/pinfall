//! 默认实时模式的启动引导。
//!
//! 桌面壳不直接实现采集；它调用同目录的 `pinfall-cli.exe` 把当前日窗口写进
//! `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`。构建在后台线程里进行，GUI 先显示
//! 不透明加载层；构建完成后主线程再打开本地库。没有可用的 CLI、网络失败且没有
//! 上次成功数据时，界面显示显式错误，绝不退回演示数据。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 默认实时库路径：`%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`。
///
/// 数据与设置分开：设置仍在 `%APPDATA%\Pinfall\settings.json`，采集库属于本地数据。
pub fn default_live_db_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("data"));
    base.join("Pinfall").join("pinfall-live.sqlite")
}

/// 找到与当前 GUI 同目录的 CLI。发布包必须同时携带两个 EXE。
fn cli_binary() -> Result<PathBuf, String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("无法定位当前程序：{error}"))?;
    let directory = executable
        .parent()
        .ok_or_else(|| "当前程序没有父目录".to_owned())?;
    let name = if cfg!(windows) {
        "pinfall-cli.exe"
    } else {
        "pinfall-cli"
    };
    let candidate = directory.join(name);
    if candidate.is_file() {
        Ok(candidate)
    } else {
        Err(format!(
            "未找到 {}；请使用发布包，或先运行 cargo build -p pinfall-cli",
            candidate.display()
        ))
    }
}

/// 启动后台实时构建，返回一个只会发送一次的接收端。
pub fn spawn_live_build(db: PathBuf) -> Receiver<Result<(), String>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(build_live(&db));
    });
    receiver
}

fn build_live(db: &Path) -> Result<(), String> {
    let cli = cli_binary()?;
    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建数据目录 {}：{error}", parent.display()))?;
    }
    let log_dir = db
        .parent()
        .map(|parent| parent.join("logs"))
        .unwrap_or_else(|| PathBuf::from("logs"));
    std::fs::create_dir_all(&log_dir)
        .map_err(|error| format!("无法创建日志目录 {}：{error}", log_dir.display()))?;
    let mut command = live_command(&cli, db, &log_dir);
    let output = command
        .output()
        .map_err(|error| format!("无法启动 {}：{error}", cli.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "未知".to_owned());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    let lines = detail.lines().rev().take(6).collect::<Vec<_>>();
    let detail = lines.into_iter().rev().collect::<Vec<_>>().join(" · ");
    Err(format!("pinfall-cli 退出码 {code}：{detail}"))
}

fn live_command(cli: &Path, db: &Path, log_dir: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        .arg("--db")
        .arg(db)
        .arg("--log-dir")
        .arg(log_dir)
        .arg("build")
        .arg("--window")
        .arg("day")
        .arg("--live")
        .arg("--sources-preset")
        .arg("app")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_db_is_under_pinfall_data_dir() {
        let path = default_live_db_path();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("pinfall-live.sqlite")
        );
        assert!(
            path.components()
                .any(|component| component.as_os_str() == "Pinfall"),
            "{}",
            path.display()
        );
    }

    #[test]
    fn live_command_uses_the_current_day_and_live_mode() {
        let command = live_command(
            Path::new("pinfall-cli.exe"),
            Path::new("C:\\data\\live.sqlite"),
            Path::new("C:\\data\\logs"),
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "--db",
                "C:\\data\\live.sqlite",
                "--log-dir",
                "C:\\data\\logs",
                "build",
                "--window",
                "day",
                "--live",
                "--sources-preset",
                "app"
            ]
        );
    }
}
