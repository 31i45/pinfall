//! 语言标记：中文、英文与三种欧洲语言（法/德/西），其余语言统一归入 `Unknown`。
//!
//! `Lang` 只表达「这条文档/这个词项属于哪种语言」，不承担语种识别：
//! [`Lang::from_dominant_script`] 只能分辨汉字与拉丁字母，法语/德语/西语必须由
//! 来源侧 `lang_hint`（采集层）或 whatlang（关键词层）显式给出。

use serde::{Deserialize, Serialize};

/// 文本语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    /// 中文。
    Zh,
    /// 英文。
    En,
    /// 法语。
    Fr,
    /// 德语。
    De,
    /// 西班牙语。
    Es,
    /// 未识别或其他语言。
    Unknown,
}

impl Lang {
    /// 拉丁字母书写：英/法/德/西。关键词层据此选择对应词干算法与停用词表。
    pub fn is_latin_script(self) -> bool {
        matches!(self, Self::En | Self::Fr | Self::De | Self::Es)
    }

    /// 中文优先的判定：汉字符号占比超过阈值即视为中文。
    ///
    /// 拉丁字母一律判为 `En`：语言标记本身无法区分英/法/德/西，
    /// 这三种语言只能由来源提示或 whatlang 显式给出，这里**不猜语种**。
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

    #[test]
    fn latin_script_never_guesses_a_specific_language() {
        // 脚本判定只有「汉字 vs 拉丁」两档：法语标题仍判 En，语种由提示/whatlang 决定。
        assert_eq!(
            Lang::from_dominant_script("Le Sénat adopte le budget"),
            Lang::En
        );
        assert_eq!(
            Lang::from_dominant_script("Bundestag beschließt Haushalt"),
            Lang::En
        );
        assert_eq!(
            Lang::from_dominant_script("El Congreso aprueba el presupuesto"),
            Lang::En
        );
    }

    #[test]
    fn only_latin_languages_use_latin_script() {
        for lang in [Lang::En, Lang::Fr, Lang::De, Lang::Es] {
            assert!(lang.is_latin_script(), "{lang:?}");
        }
        for lang in [Lang::Zh, Lang::Unknown] {
            assert!(!lang.is_latin_script(), "{lang:?}");
        }
    }

    #[test]
    fn serde_slugs_are_stable() {
        let pairs = [
            (Lang::Zh, "\"zh\""),
            (Lang::En, "\"en\""),
            (Lang::Fr, "\"fr\""),
            (Lang::De, "\"de\""),
            (Lang::Es, "\"es\""),
            (Lang::Unknown, "\"unknown\""),
        ];
        for (lang, slug) in pairs {
            let encoded = serde_json::to_string(&lang).expect("可序列化");
            assert_eq!(encoded, slug);
            let decoded: Lang = serde_json::from_str(slug).expect("可反序列化");
            assert_eq!(decoded, lang);
        }
    }
}
