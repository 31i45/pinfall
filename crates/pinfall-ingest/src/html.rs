//! HTML 实体解码与标签剥离。
//!
//! RSS 的 `description` 常带 HTML，标题里偶尔残留 `&amp;` 之类实体；两者都必须在
//! 交给 `pinfall_types::normalize_title` 之前处理干净，否则同一条新闻会因实体写法
//! 不同而得到不同文本。

use pinfall_types::collapse_whitespace;

/// 块级标签：剥离时补一个空格，避免相邻段落被拼成一个词。
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "ul",
];

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "horbar" => "\u{2015}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "hellip" => "\u{2026}",
        "middot" => "\u{00B7}",
        "bull" => "\u{2022}",
        "prime" => "\u{2032}",
        "Prime" => "\u{2033}",
        "deg" => "\u{00B0}",
        "plusmn" => "\u{00B1}",
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "frac12" => "\u{00BD}",
        "sect" => "\u{00A7}",
        "para" => "\u{00B6}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        "cent" => "\u{00A2}",
        "larr" => "\u{2190}",
        "rarr" => "\u{2192}",
        "harr" => "\u{2194}",
        "ne" => "\u{2260}",
        "le" => "\u{2264}",
        "ge" => "\u{2265}",
        _ => return None,
    })
}

fn decode_at(chars: &[char], start: usize) -> Option<(String, usize)> {
    let limit = (start + 12).min(chars.len());
    let semi = (start + 1..limit).find(|&index| chars[index] == ';')?;
    let name: String = chars[start + 1..semi].iter().collect();
    if name.is_empty() {
        return None;
    }
    let text = if let Some(rest) = name.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            rest.parse::<u32>().ok()?
        };
        char::from_u32(code)?.to_string()
    } else {
        named_entity(&name)?.to_owned()
    };
    Some((text, semi + 1))
}

/// 解码 HTML 实体；未知实体原样保留，绝不丢字符。
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '&' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        match decode_at(&chars, index) {
            Some((text, next)) => {
                out.push_str(&text);
                index = next;
            }
            None => {
                out.push('&');
                index += 1;
            }
        }
    }
    out
}

/// 剥离 HTML 标签；块级标签替换为空格，未闭合的 `<` 之后内容丢弃。
///
/// `<script>` / `<style>` 的**内容**也一并丢弃：它们是代码，不是正文。
pub fn strip_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let ch = input[index..].chars().next().expect("索引落在字符边界");
        if ch != '<' {
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        let Some(offset) = input[index..].find('>') else {
            break;
        };
        let end = index + offset;
        let raw_tag = input[index + 1..end].trim_start();
        let closing = raw_tag.starts_with('/');
        let name = raw_tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        if !closing && matches!(name.as_str(), "script" | "style") {
            let close = format!("</{name}");
            let rest = input[end + 1..].to_ascii_lowercase();
            match rest.find(&close) {
                Some(relative) => {
                    out.push(' ');
                    index = end + 1 + relative;
                }
                None => break,
            }
            continue;
        }

        if BLOCK_TAGS.contains(&name.as_str()) {
            out.push(' ');
        }
        index = end + 1;
    }
    out
}

/// HTML → 纯文本：剥标签、解实体、折叠空白。
pub fn html_to_text(input: &str) -> String {
    collapse_whitespace(&decode_entities(&strip_tags(input)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_named_and_numeric_entities() {
        assert_eq!(decode_entities("A &amp; B &lt;c&gt;"), "A & B <c>");
        assert_eq!(decode_entities("&#8364;5 &#x4E2D;"), "€5 中");
        assert_eq!(decode_entities("&unknown; &"), "&unknown; &");
        assert_eq!(decode_entities("a &amp"), "a &amp");
    }

    #[test]
    fn decodes_chinese_punctuation_entities() {
        assert_eq!(
            decode_entities("&ldquo;引号&rdquo;"),
            "\u{201C}引号\u{201D}"
        );
    }

    #[test]
    fn strips_tags_and_keeps_word_boundaries() {
        let html = "<p>第一段</p><p>第二段</p><br/>尾巴";
        assert_eq!(strip_tags(html), " 第一段  第二段  尾巴");
        assert_eq!(html_to_text(html), "第一段 第二段 尾巴");
    }

    #[test]
    fn drops_script_and_style_content() {
        let html = "<div class=\"x\">a<script>evil()</script>b<style>.a{}</style>c</div>";
        assert_eq!(html_to_text(html), "a b c");
    }

    #[test]
    fn text_without_markup_is_stable() {
        assert_eq!(html_to_text("  普通  文本 "), "普通 文本");
        assert_eq!(html_to_text(""), "");
    }
}
