//! 默认实时模式的采集引导。
//!
//! 桌面壳不直接实现采集；它用 `--internal-cli` **重新执行自身**，把当前日窗口写进
//! `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`（发布包只有一个 exe，CLI 由同一进程的
//! 参数分派提供）。构建在后台线程里进行：有快照时界面先出图再刷新，没有快照时才显示
//! 加载层。采集进程可取消、父进程有 60 秒总预算（采集层自己 45 秒截止，见
//! [`crate::refresh::BUDGET`]）；失败绝不退回演示数据。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use crate::refresh::BUDGET;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 轮询采集进程的间隔：取消与超时的响应延迟上限。
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// 后台采集失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveFailure {
    /// 用户取消。
    Cancelled,
    /// 超过总预算被中止。
    Timeout,
    /// 采集线程意外结束（未给出结果）。
    Interrupted,
    /// 其他失败：启动失败、退出码非零等。
    Failed(String),
}

/// 在途的后台采集。
pub struct LiveBoot {
    receiver: Receiver<Result<(), LiveFailure>>,
    cancel: Arc<AtomicBool>,
}

impl LiveBoot {
    /// 启动后台采集；返回句柄可轮询结果或取消。
    pub fn spawn(db: PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let token = Arc::clone(&cancel);
        thread::spawn(move || {
            let _ = sender.send(build_live(&db, &token));
        });
        Self { receiver, cancel }
    }

    /// 采集已结束则返回结果；仍在运行返回 `None`。
    ///
    /// 采集线程 panic 导致通道断开时返回 [`LiveFailure::Interrupted`]，界面据此显示
    /// 显式错误，而不是永远转圈。
    pub fn try_result(&self) -> Option<Result<(), LiveFailure>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(LiveFailure::Interrupted)),
        }
    }

    /// 请求取消：置取消位，后台线程在下一次轮询时结束子进程。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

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

/// 采集子进程就是当前可执行文件：同一个 exe 以 `--internal-cli` 重新进入 CLI。
///
/// 不再查找同目录的 `pinfall-cli.exe`：单 exe 发布包里没有第二个文件，
/// 而 `current_exe()` 在任何安装方式（portable/解压/任意工作目录）下都成立。
fn self_binary() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|error| format!("无法定位当前程序：{error}"))
}

fn build_live(db: &Path, cancel: &AtomicBool) -> Result<(), LiveFailure> {
    let cli = self_binary().map_err(LiveFailure::Failed)?;
    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            LiveFailure::Failed(format!("无法创建数据目录 {}：{error}", parent.display()))
        })?;
    }
    let log_dir = db
        .parent()
        .map(|parent| parent.join("logs"))
        .unwrap_or_else(|| PathBuf::from("logs"));
    std::fs::create_dir_all(&log_dir).map_err(|error| {
        LiveFailure::Failed(format!("无法创建日志目录 {}：{error}", log_dir.display()))
    })?;

    let mut child = live_command(&cli, db, &log_dir)
        .spawn()
        .map_err(|error| LiveFailure::Failed(format!("无法启动 {}：{error}", cli.display())))?;
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            terminate(&mut child);
            return Err(LiveFailure::Cancelled);
        }
        if started.elapsed() >= BUDGET {
            terminate(&mut child);
            return Err(LiveFailure::Timeout);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let (stdout, stderr) = collect_output(&mut child);
                return check_status(status, &stdout, &stderr);
            }
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(error) => {
                terminate(&mut child);
                return Err(LiveFailure::Failed(format!("等待采集进程失败：{error}")));
            }
        }
    }
}

/// 结束子进程并回收，避免留下孤儿进程。
fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 读取已经结束的子进程输出；子进程退出后管道会读到 EOF。
fn collect_output(child: &mut Child) -> (String, String) {
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(handle) = child.stdout.as_mut() {
        let _ = handle.read_to_string(&mut stdout);
    }
    if let Some(handle) = child.stderr.as_mut() {
        let _ = handle.read_to_string(&mut stderr);
    }
    (stdout, stderr)
}

fn check_status(status: ExitStatus, stdout: &str, stderr: &str) -> Result<(), LiveFailure> {
    if status.success() {
        return Ok(());
    }
    let code = status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "未知".to_owned());
    let detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    let lines = detail.lines().rev().take(6).collect::<Vec<_>>();
    let detail = lines.into_iter().rev().collect::<Vec<_>>().join(" · ");
    Err(LiveFailure::Failed(format!(
        "采集子进程退出码 {code}：{detail}"
    )))
}

fn live_command(cli: &Path, db: &Path, log_dir: &Path) -> Command {
    let mut command = Command::new(cli);
    command
        // 子进程是同一个 GUI 子系统 exe：这个标记让它在建窗之前转入 CLI 分派。
        .arg(pinfall_cli::INTERNAL_CLI_FLAG)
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
    fn live_command_re_executes_self_with_the_internal_flag() {
        let command = live_command(
            Path::new("pinfall-app.exe"),
            Path::new("C:\\data\\live.sqlite"),
            Path::new("C:\\data\\logs"),
        );
        assert_eq!(
            command.get_program().to_string_lossy(),
            "pinfall-app.exe",
            "子进程必须是当前 exe 自身"
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "--internal-cli",
                "--db",
                "C:\\data\\live.sqlite",
                "--log-dir",
                "C:\\data\\logs",
                "build",
                "--window",
                "day",
                "--live",
                "--sources-preset",
                "app",
            ]
        );
    }
}
