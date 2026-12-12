//! 原子文件写入：先写同目录临时文件，`fsync` 后再 rename 覆盖目标。
//!
//! 临时文件名带进程号与自增序号，避免并发写同一快照时互相覆盖。
//! 分两段暴露（`stage` + `commit`），由调用方控制 rename 时机；
//! 中途失败时 `Drop` 会清理临时文件且不触碰旧文件。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 已落盘但尚未 rename 的临时文件；未 commit 时 Drop 会自动清理。
pub struct StagedWrite {
    temp: PathBuf,
    target: PathBuf,
    committed: bool,
}

impl StagedWrite {
    /// rename 临时文件覆盖目标。
    pub fn commit(mut self) -> std::io::Result<()> {
        fs::rename(&self.temp, &self.target)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

/// 把字节写入目标同目录的隐藏临时文件并 `fsync`，返回待提交句柄。
pub fn stage(path: &Path, bytes: &[u8]) -> std::io::Result<StagedWrite> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    fs::create_dir_all(&parent)?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "快照路径缺少合法文件名")
        })?;
    let stamp = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{file_name}.{}.{stamp}.tmp", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    drop(file);

    Ok(StagedWrite {
        temp,
        target: path.to_path_buf(),
        committed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        stage(path, bytes)?.commit()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间早于纪元")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pinfall-atomic-{tag}-{nanos}"));
        fs::create_dir_all(&dir).expect("创建临时目录");
        dir
    }

    #[test]
    fn atomic_write_replaces_whole_file() {
        let dir = temp_dir("replace");
        let path = dir.join("nested").join("snapshot.json");
        atomic_write(&path, b"first").expect("首次写入");
        atomic_write(&path, b"second").expect("覆盖写入");
        assert_eq!(fs::read(&path).expect("读取"), b"second");

        let leftovers: Vec<_> = fs::read_dir(path.parent().expect("父目录"))
            .expect("列出目录")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时文件");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dropping_uncommitted_stage_keeps_old_file() {
        let dir = temp_dir("discard");
        let path = dir.join("snapshot.json");
        atomic_write(&path, b"old").expect("旧文件");
        {
            let staged = stage(&path, b"new").expect("准备临时文件");
            drop(staged);
        }
        assert_eq!(fs::read(&path).expect("读取"), b"old");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("列出目录")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "未提交的临时文件必须清理");
        let _ = fs::remove_dir_all(dir);
    }
}
