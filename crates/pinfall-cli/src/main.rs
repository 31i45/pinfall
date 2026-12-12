//! Pinfall CLI 可执行入口。

fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(pinfall_cli::main_entry(std::env::args_os()))
}
