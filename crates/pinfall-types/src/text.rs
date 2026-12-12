//! 文本规范化：全流程只在这里定义，避免采集、关键词、地理各自实现一套。

use unicode_normalization::UnicodeNormalization;

/// Unicode NFC 规范化。
pub fn nfc(input: &str) -> String {
    input.nfc().collect()
}

/// 折叠连续空白为单个空格，并去除首尾空白。
pub fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// 标题规范化：NFC + 空白折叠。
pub fn normalize_title(input: &str) -> String {
    collapse_whitespace(&nfc(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfc_composes_combining_marks() {
        let decomposed = "e\u{0301}";
        assert_eq!(nfc(decomposed), "\u{00e9}");
    }

    #[test]
    fn whitespace_is_collapsed() {
        assert_eq!(collapse_whitespace("  a \t\n b  "), "a b");
        assert_eq!(collapse_whitespace("   "), "");
        assert_eq!(collapse_whitespace("地震\t\t速报"), "地震 速报");
    }

    #[test]
    fn normalize_title_is_idempotent() {
        let once = normalize_title("  Tokyo   quake\t");
        assert_eq!(normalize_title(&once), once);
    }
}
