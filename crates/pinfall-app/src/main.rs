//! `pinfall-app` 可执行入口。

// Release 构建必须是 Windows GUI 子系统，双击和从资源管理器启动都不出现控制台黑窗。
// Debug 保留控制台，便于 `cargo run` 直接看到日志与 panic。
#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use pinfall_app::{RunOptions, run};

fn main() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().collect();
    // 单 exe 分派必须发生在任何 GUI 初始化之前：采集子进程（`--internal-cli`）
    // 与终端里的 `pinfall-app.exe build ...` 都只跑 CLI，不建窗、不碰单实例。
    if pinfall_cli::wants_cli(&raw) {
        // GUI 子系统进程默认没有控制台；附着失败说明调用方在用管道，继续写标准流即可。
        pinfall_platform::attach_parent_console();
        return ExitCode::from(pinfall_cli::main_entry_from_process(raw));
    }
    let options = match parse(
        raw.into_iter()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned()),
    )
    .and_then(|options| resolve_mode(options, std::env::var_os("PINFALL_DATA").is_some()))
    {
        Ok(options) => options,
        Err(message) => {
            fatal(&format!(
                "{message}\n\nusage: pinfall-app [--live] [--demo] [--db PATH | PATH]"
            ));
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            fatal(&format!("pinfall-app: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn fatal(message: &str) {
    eprintln!("{message}");
    #[cfg(target_os = "windows")]
    pinfall_platform::show_error_dialog("Pinfall", message);
}

fn parse(args: impl Iterator<Item = String>) -> Result<RunOptions, String> {
    let mut options = RunOptions::default();
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--demo" => options.demo = true,
            "--live" => options.live = true,
            "--db" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--db 需要一个本地库路径".to_owned())?;
                if options.db.is_some() {
                    return Err("only one --db path may be given".to_owned());
                }
                options.db = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                return Err("Pinfall desktop shell".to_owned());
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown flag: {flag}"));
            }
            path => {
                if options.fixture.is_some() || options.db.is_some() {
                    return Err("only one data path may be given".to_owned());
                }
                options.fixture = Some(PathBuf::from(path));
            }
        }
    }
    Ok(options)
}

/// 默认体验是实时新闻：没有显式 `--demo`、`--db`、快照路径或 `PINFALL_DATA` 时，
/// 启动前先采集当前日窗口。`--demo` 始终保留为完全离线的走查入口。
fn resolve_mode(mut options: RunOptions, data_env: bool) -> Result<RunOptions, String> {
    if options.demo && options.live {
        return Err("--demo 与 --live 不能同时使用".to_owned());
    }
    if options.demo {
        options.live = false;
        options.live_db = None;
        return Ok(options);
    }
    if options.live {
        if options.fixture.is_some() {
            return Err("--live 不能与快照路径同时使用".to_owned());
        }
        if options.live_db.is_none() {
            options.live_db = options.db.take();
        }
        return Ok(options);
    }
    let explicit_data = options.db.is_some() || options.fixture.is_some() || data_env;
    if !explicit_data {
        options.live = true;
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process_args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn single_exe_dispatch_keeps_gui_and_cli_apart() {
        // GUI 自己的入口不能被误判成 CLI。
        for gui in [
            vec!["pinfall-app"],
            vec!["pinfall-app", "--demo"],
            vec!["pinfall-app", "--db", "x.sqlite"],
        ] {
            assert!(!pinfall_cli::wants_cli(&process_args(&gui)), "{gui:?}");
        }
        // 采集子进程与终端里的直接调用都必须走 CLI。
        for cli in [
            vec!["pinfall-app", "--internal-cli", "build"],
            vec!["pinfall-app", "build", "--window", "day"],
        ] {
            assert!(pinfall_cli::wants_cli(&process_args(&cli)), "{cli:?}");
        }
    }

    fn args(values: &[&str]) -> std::vec::IntoIter<String> {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn demo_flag_is_parsed() {
        let options =
            resolve_mode(parse(args(&["--demo"])).expect("合法参数"), false).expect("合法模式");
        assert!(options.demo);
        assert!(!options.live);
        assert!(options.fixture.is_none());
    }

    #[test]
    fn path_is_parsed_without_live() {
        let options =
            resolve_mode(parse(args(&["data.json"])).expect("合法参数"), false).expect("合法模式");
        assert!(!options.demo);
        assert!(!options.live);
        assert_eq!(
            options.fixture.as_deref(),
            Some(std::path::Path::new("data.json"))
        );
    }

    #[test]
    fn no_arguments_defaults_to_live() {
        let options =
            resolve_mode(parse(args(&[])).expect("合法参数"), false).expect("默认实时模式");
        assert!(options.live);
        assert!(!options.demo);
        assert!(options.live_db.is_none());
    }

    #[test]
    fn explicit_db_disables_default_live() {
        let options = resolve_mode(
            parse(args(&["--db", "existing.sqlite"])).expect("合法参数"),
            false,
        )
        .expect("本地库模式");
        assert!(!options.live);
        assert_eq!(
            options.db.as_deref(),
            Some(std::path::Path::new("existing.sqlite"))
        );
    }

    #[test]
    fn live_with_db_builds_into_that_db() {
        let options = resolve_mode(
            parse(args(&["--live", "--db", "live.sqlite"])).expect("合法参数"),
            false,
        )
        .expect("实时模式");
        assert!(options.live);
        assert!(options.db.is_none());
        assert_eq!(
            options.live_db.as_deref(),
            Some(std::path::Path::new("live.sqlite"))
        );
    }

    #[test]
    fn demo_and_live_conflict() {
        assert!(
            resolve_mode(parse(args(&["--demo", "--live"])).expect("合法参数"), false).is_err()
        );
    }

    #[test]
    fn live_with_snapshot_path_is_rejected() {
        assert!(
            resolve_mode(
                parse(args(&["--live", "data.json"])).expect("合法参数"),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_flag_is_rejected() {
        assert!(parse(args(&["--nope"])).is_err());
    }
}
