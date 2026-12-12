//! 文本折叠：地名匹配的唯一规范化入口。
//!
//! 规则：NFKC → NFD → 去组合附加符号 → 小写 → 标点归一 → 空白折叠。
//! 目的是同时容忍全角/半角、大小写、重音符号与常见标点差异；
//! 中文保持原样（Han 字符不会被分解）。

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// 把任意文本折叠成匹配键。
pub fn fold(input: &str) -> String {
    fold_impl(input, false).0
}

/// 折叠文本并记录每个折叠字节是否来自大写字符。
///
/// 返回的第二个向量与折叠文本等长，用于拒绝小写普通单词（如 `tours`、`metro`）
/// 被误判为单字地名。
pub fn fold_with_case(input: &str) -> (String, Vec<bool>) {
    fold_impl(input, true)
}

fn fold_impl(input: &str, track_case: bool) -> (String, Vec<bool>) {
    let mut out = String::with_capacity(input.len());
    let mut cases = if track_case {
        Vec::with_capacity(input.len())
    } else {
        Vec::new()
    };
    let mut pending_space = false;

    for ch in input.nfkc().nfd() {
        if is_combining_mark(ch) {
            continue;
        }
        let upper = ch.is_uppercase();
        for lower in ch.to_lowercase() {
            match lower {
                '.' | '\'' | '\u{2019}' | '\u{02BC}' => continue,
                c if c.is_alphanumeric() => {
                    if pending_space && !out.is_empty() {
                        out.push(' ');
                        if track_case {
                            cases.push(false);
                        }
                    }
                    pending_space = false;
                    out.push(c);
                    if track_case {
                        cases.extend(std::iter::repeat_n(upper, c.len_utf8()));
                    }
                }
                _ => {
                    pending_space = !out.is_empty();
                }
            }
        }
    }
    (out, cases)
}

/// 是否含 CJK 及东亚文字；这类别名的左右不需要拉丁词边界。
pub fn has_cjk(text: &str) -> bool {
    text.chars().any(|ch| ch as u32 >= 0x2E80)
}

/// 拉丁别名的词边界：邻接字符不得是字母或数字。
pub fn boundary_ok(bytes: &[u8], start: usize, end: usize, cjk: bool) -> bool {
    if cjk {
        return true;
    }
    if start > 0 {
        let prev = prev_char(bytes, start);
        if prev.is_alphanumeric() {
            return false;
        }
    }
    if end < bytes.len() {
        let next = next_char(bytes, end);
        if next.is_alphanumeric() {
            return false;
        }
    }
    true
}

/// 读取 `pos` 之前的字符；`pos` 必须落在字符边界上。
pub fn prev_char(bytes: &[u8], pos: usize) -> char {
    let mut start = pos.saturating_sub(1);
    while start > 0 && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    std::str::from_utf8(&bytes[start..pos])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or('\u{FFFD}')
}

/// 读取 `pos` 处的字符。
pub fn next_char(bytes: &[u8], pos: usize) -> char {
    std::str::from_utf8(&bytes[pos..])
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or('\u{FFFD}')
}

/// 当前字节处字符的 UTF-8 长度。
pub fn char_len(byte: u8) -> usize {
    match byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

/// 前 3 个字节构成的分桶键；调用方保证长度至少为 3。
pub fn bucket_key(text: &str) -> u32 {
    let bytes = text.as_bytes();
    (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_case_and_accents() {
        assert_eq!(fold("Zürich"), "zurich");
        assert_eq!(fold("São Paulo"), "sao paulo");
        assert_eq!(fold("San José"), "san jose");
        assert_eq!(fold("MÜNCHEN"), "munchen");
    }

    #[test]
    fn folds_fullwidth_and_punctuation() {
        assert_eq!(fold("ＴＯＫＹＯ ２０２６"), "tokyo 2026");
        assert_eq!(fold("Washington, D.C."), "washington dc");
        assert_eq!(fold("  New   York  "), "new york");
        assert_eq!(fold("Saint-Denis"), "saint denis");
        assert_eq!(fold("O'Fallon"), "ofallon");
    }

    #[test]
    fn keeps_han_characters() {
        assert_eq!(fold("北京 时间"), "北京 时间");
        assert!(has_cjk("纽约"));
        assert!(!has_cjk("New York"));
    }

    #[test]
    fn boundary_rejects_subword() {
        let text = fold("parisian");
        let bytes = text.as_bytes();
        assert!(!boundary_ok(bytes, 0, 5, false));
        let text = fold("paris-based");
        let bytes = text.as_bytes();
        assert!(boundary_ok(bytes, 0, 5, false));
    }

    #[test]
    fn bucket_key_is_first_three_bytes() {
        assert_eq!(bucket_key("new york"), bucket_key("new jersey"));
        assert_ne!(bucket_key("new york"), bucket_key("york"));
    }
}
