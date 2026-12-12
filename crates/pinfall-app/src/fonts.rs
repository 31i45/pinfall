//! 字体：egui 默认字体不含中日韩字形，中文界面必须补一份系统字体。
//!
//! 按候选路径加载（Windows 优先微软雅黑/黑体），只作为回退字体追加，不改变拉丁
//! 字形的观感。找不到时任其返回 `false`，由界面明确提示并切到英文。

use std::path::{Path, PathBuf};

use egui::{FontData, FontDefinitions, FontFamily};

/// 安装系统 CJK 字体；返回是否成功找到并安装。
pub fn install(ctx: &egui::Context) -> bool {
    let Some((bytes, index)) = load_first(candidates(), |path| std::fs::read(path)) else {
        return false;
    };

    let mut definitions = FontDefinitions::default();
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    definitions
        .font_data
        .insert("pinfall-cjk".to_owned(), data.into());
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(list) = definitions.families.get_mut(&family) {
            list.push("pinfall-cjk".to_owned());
        }
    }
    ctx.set_fonts(definitions);
    true
}

fn load_first(
    candidates: Vec<(PathBuf, u32)>,
    mut read: impl FnMut(&Path) -> std::io::Result<Vec<u8>>,
) -> Option<(Vec<u8>, u32)> {
    candidates.into_iter().find_map(|(path, index)| {
        read(&path)
            .ok()
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| (bytes, index))
    })
}

fn candidates() -> Vec<(PathBuf, u32)> {
    let mut list = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("WINDIR") {
            let fonts = Path::new(&root).join("Fonts");
            for (name, index) in [
                ("msyh.ttc", 0),
                ("msyhl.ttc", 0),
                ("simhei.ttf", 0),
                ("Deng.ttf", 0),
                ("simsun.ttc", 0),
            ] {
                list.push((fonts.join(name), index));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        list.push((PathBuf::from("/System/Library/Fonts/PingFang.ttc"), 0));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for path in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
        ] {
            list.push((PathBuf::from(path), 0));
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_and_empty_candidates_fall_through() {
        let candidates = vec![
            (PathBuf::from("unreadable"), 0),
            (PathBuf::from("empty"), 1),
            (PathBuf::from("working"), 2),
        ];
        let loaded = load_first(candidates, |path| match path.to_str() {
            Some("unreadable") => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected",
            )),
            Some("empty") => Ok(Vec::new()),
            Some("working") => Ok(vec![1, 2, 3]),
            _ => unreachable!(),
        })
        .expect("必须继续尝试可用候选");
        assert_eq!(loaded, (vec![1, 2, 3], 2));
    }

    #[test]
    fn candidates_are_available() {
        let list = candidates();
        assert!(!list.is_empty());
        #[cfg(target_os = "windows")]
        assert!(
            list.iter()
                .all(|(path, _)| path.to_string_lossy().contains("Fonts"))
        );
    }
}
