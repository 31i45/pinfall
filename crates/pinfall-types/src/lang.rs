//! 语言标记：MVP 只区分中、英、未知，其余语言统一归入 `Unknown`。

use serde::{Deserialize, Serialize};

/// 文本语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    /// 中文。
    Zh,
    /// 英文。
    En,
    /// 未识别或其他语言。
    Unknown,
}

impl Lang {
    /// 中文优先的判定：汉字符号占比超过阈值即视为中文。
    pub fn from_dominant_script(text: &str) -> Self {
        let mut han = 0usize;
        let mut latin = 0usize;
        for ch in text.chars() {
            if matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF) {
                han += 1;
            } else if ch.is_ascii_alphabetic() {
                latin += 1;
            }
        }
        if han == 0 && latin == 0 {
            return Self::Unknown;
        }
        if han * 4 >= latin { Self::Zh } else { Self::En }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_scripts() {
        assert_eq!(Lang::from_dominant_script("东京发生地震"), Lang::Zh);
        assert_eq!(Lang::from_dominant_script("Tokyo earthquake"), Lang::En);
        assert_eq!(Lang::from_dominant_script("123 456"), Lang::Unknown);
        assert_eq!(Lang::from_dominant_script("美联储 Fed 加息"), Lang::Zh);
    }
}
