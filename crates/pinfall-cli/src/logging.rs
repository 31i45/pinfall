//! 日志：文件始终落盘，stderr 默认只显示警告，`--verbose` 才输出 INFO。

use std::path::{Path, PathBuf};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// 持有非阻塞日志写入线程的 guard；drop 时保证日志落盘。
pub struct LogGuard {
    _guard: WorkerGuard,
}

/// 单个日志达到此大小时，在下一次启动轮替；进程运行中不切分。
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// 初始化日志；默认写入 `data/logs/pinfall.log`，只保留一个上一轮的 `.1` 文件。
pub fn init(log_dir: Option<&Path>, verbose: bool) -> std::io::Result<LogGuard> {
    let dir = log_dir.map_or_else(|| PathBuf::from("data/logs"), Path::to_path_buf);
    std::fs::create_dir_all(&dir)?;
    rotate_if_needed(&dir)?;
    let (writer, guard) =
        tracing_appender::non_blocking(tracing_appender::rolling::never(&dir, "pinfall.log"));

    let file_filter =
        EnvFilter::try_from_env("PINFALL_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let file_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_writer(writer)
        .with_filter(file_filter);

    let console_level = if verbose {
        LevelFilter::DEBUG
    } else {
        LevelFilter::WARN
    };
    let console_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(false)
        .with_writer(std::io::stderr)
        .with_filter(console_level);

    let _ = tracing_subscriber::registry()
        .with(file_layer)
        .with(console_layer)
        .try_init();

    Ok(LogGuard { _guard: guard })
}

fn rotate_if_needed(dir: &Path) -> std::io::Result<()> {
    let current = dir.join("pinfall.log");
    let should_rotate = match std::fs::metadata(&current) {
        Ok(metadata) => metadata.len() >= MAX_LOG_BYTES,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !should_rotate {
        return Ok(());
    }

    let previous = dir.join("pinfall.log.1");
    match std::fs::remove_file(&previous) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::fs::rename(current, previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_only_one_previous_generation() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pinfall-log-{stamp}"));
        std::fs::create_dir_all(&dir).expect("日志目录");
        let current = dir.join("pinfall.log");
        let previous = dir.join("pinfall.log.1");
        std::fs::write(&current, vec![b'x'; MAX_LOG_BYTES as usize]).expect("当前日志");
        std::fs::write(&previous, "older").expect("旧日志");

        rotate_if_needed(&dir).expect("轮替");
        assert!(!current.exists());
        assert_eq!(
            std::fs::metadata(&previous).expect("上一轮日志").len(),
            MAX_LOG_BYTES
        );

        std::fs::write(&current, "small").expect("新当前日志");
        rotate_if_needed(&dir).expect("小日志不轮替");
        assert_eq!(std::fs::read(&current).expect("当前内容"), b"small");
        std::fs::write(&current, "new").expect("第二次轮替内容");
        // 直接覆盖到阈值，避免依赖 tracing 的全局 subscriber。
        std::fs::write(&current, vec![b'n'; MAX_LOG_BYTES as usize]).expect("第二个大日志");
        rotate_if_needed(&dir).expect("第二次轮替");
        assert_eq!(
            std::fs::read(&previous).expect("只保留最新上一轮"),
            vec![b'n'; MAX_LOG_BYTES as usize]
        );
        assert_eq!(std::fs::read_dir(&dir).expect("目录项").count(), 1);

        std::fs::remove_dir_all(dir).expect("清理临时目录");
    }
}
