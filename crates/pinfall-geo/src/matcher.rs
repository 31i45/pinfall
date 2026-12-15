//! 首字符分桶 + 最长匹配。
//!
//! 资产中的别名已按 `(前 3 字节, 字节长度降序, 文本)` 排序；运行时只需为每个
//! 分桶记录区间，即可在 O(log 桶数 + 桶内候选数) 内找到当前位置的最长命中。
//! 不构建 Aho-Corasick 自动机，加载快、内存小、结果确定。

use crate::fold::{boundary_ok, bucket_key, char_len};
use crate::model::{AliasTarget, Gazetteer, TEXT_CJK};

/// 两字中文地名的歧义表：单独出现时几乎都是普通词或机构名的一部分。
const AMBIGUOUS_TWO_CHAR: &[&str] = &[
    "中山", "长安", "东山", "光明", "和平", "友谊", "新华", "人民", "解放", "建设", "发展", "文化",
    "中心", "公园", "大学", "医院", "银行", "公司", "集团", "东方", "南山", "北海",
];

/// 行政后缀：`中山市/中山区/中山县` 这类才是地名，允许两字别名命中。
const ADMIN_SUFFIXES: &[char] = &[
    '市', '区', '县', '州', '省', '镇', '乡', '村', '岛', '港', '府', '郡', '旗', '盟',
];

/// 场所/机构后缀：`中山路/中山公园` 这类不得当成城市。
const VENUE_SUFFIXES: &[char] = &[
    '路', '街', '道', '园', '桥', '站', '场', '院', '校', '局', '厅', '部', '会', '公', '司', '集',
    '团', '银', '行', '店', '楼', '苑', '报', '网', '社', '台', '视', '刊', '邮',
];

/// 媒体名停用表：命中位置落在这些名字里时不得当天地点。
const MEDIA_STOPLIST: &[&str] = &[
    "新华社",
    "新华网",
    "人民网",
    "人民日报",
    "中新网",
    "中新社",
    "央视",
    "中央电视台",
    "纽约时报",
    "华盛顿邮报",
    "中山路",
    "中山公园",
    "中山大学",
    "中山医院",
];

/// 拉丁媒体名后缀：`New York Times`、`Washington Post` 不得当成城市。
const LATIN_MEDIA_SUFFIXES: &[&str] = &[
    "times",
    "post",
    "journal",
    "tribune",
    "herald",
    "chronicle",
    "gazette",
    "press",
    "telegraph",
    "observer",
    "guardian",
    "independent",
    "globe",
    "daily",
    "weekly",
    "magazine",
];

/// 一次别名命中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// 别名文本下标。
    pub text: u32,
    /// 起始字节偏移。
    pub start: usize,
    /// 结束字节偏移（不含）。
    pub end: usize,
}

#[derive(Debug, Clone, Copy)]
struct KeyGroup {
    key: u32,
    start: u32,
    end: u32,
}

/// 运行时别名索引。
pub struct AliasIndex {
    all_texts: Vec<u32>,
    all_groups: Vec<KeyGroup>,
    context_texts: Vec<u32>,
    context_groups: Vec<KeyGroup>,
}

impl AliasIndex {
    /// 从地名库构建两个视图：全部别名、仅国家/行政区（用于上下文信号）。
    pub fn build(gazetteer: &Gazetteer) -> Self {
        let all_texts: Vec<u32> = (0..gazetteer.alias_texts.len() as u32).collect();
        let context_texts: Vec<u32> = gazetteer
            .alias_texts
            .iter()
            .enumerate()
            .filter(|(_, text)| {
                gazetteer.alias_entries[text.entry_start as usize..text.entry_end as usize]
                    .iter()
                    .any(|entry| {
                        matches!(
                            entry.target,
                            AliasTarget::Country(_) | AliasTarget::Admin1(_)
                        )
                    })
            })
            .map(|(index, _)| index as u32)
            .collect();

        let all_groups = group(gazetteer, &all_texts);
        let context_groups = group(gazetteer, &context_texts);
        Self {
            all_texts,
            all_groups,
            context_texts,
            context_groups,
        }
    }

    /// 在折叠文本上做一次左到右最长匹配。
    pub fn scan(&self, gazetteer: &Gazetteer, folded: &str, context_only: bool) -> Vec<Hit> {
        let (texts, groups) = if context_only {
            (&self.context_texts, &self.context_groups)
        } else {
            (&self.all_texts, &self.all_groups)
        };

        let bytes = folded.as_bytes();
        let mut hits = Vec::new();
        let mut position = 0usize;

        while position + 3 <= bytes.len() {
            let key = bucket_key(&folded[position..]);
            let mut matched = false;

            if let Ok(group_index) = groups.binary_search_by_key(&key, |item| item.key) {
                let bucket = &groups[group_index];
                for &text_index in &texts[bucket.start as usize..bucket.end as usize] {
                    let text = &gazetteer.alias_texts[text_index as usize];
                    let alias = gazetteer.alias_text(text_index as usize);
                    if bytes[position..].starts_with(alias.as_bytes()) {
                        let end = position + alias.len();
                        if boundary_ok(bytes, position, end, text.flags & TEXT_CJK != 0)
                            && !alias_rejected(
                                bytes,
                                position,
                                end,
                                alias,
                                text.flags & TEXT_CJK != 0,
                            )
                        {
                            hits.push(Hit {
                                text: text_index,
                                start: position,
                                end,
                            });
                            position = end;
                            matched = true;
                            break;
                        }
                    }
                }
            }

            if !matched {
                position += char_len(bytes[position]);
            }
        }

        hits
    }
}

/// 中文词边界与媒体名过滤。
///
/// 中文没有空格，两字地名极易与普通词/机构名混淆。这里使用确定性的回退规则
/// （长度 ≥ 3 的中文别名直接放行；两字别名要求行政后缀或不在歧义表/场所后缀里），
/// 并拒绝落在媒体名内部的命中。规则全部是常量表，结果与平台无关。
fn alias_rejected(bytes: &[u8], start: usize, end: usize, alias: &str, cjk: bool) -> bool {
    if !cjk {
        // 拉丁：紧跟媒体/出版词时拒绝（`New York Times`、`Washington Post`）。
        let mut position = end;
        while position < bytes.len() && bytes[position] == b' ' {
            position += 1;
        }
        if position < bytes.len() {
            let rest = std::str::from_utf8(&bytes[position..]).unwrap_or("");
            let word: String = rest
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric())
                .collect();
            if LATIN_MEDIA_SUFFIXES.contains(&word.as_str()) {
                return true;
            }
        }
        return false;
    }

    let rest = std::str::from_utf8(&bytes[start..]).unwrap_or("");
    if MEDIA_STOPLIST
        .iter()
        .any(|media| rest.starts_with(media) && media.contains(alias))
    {
        return true;
    }

    let chars = alias.chars().count();
    if chars >= 3 {
        return false;
    }
    let next = rest.chars().nth(chars);
    // 行政后缀优先：`中山市/中山区` 是地名，即使别名本身歧义也放行。
    if next.is_some_and(|ch| ADMIN_SUFFIXES.contains(&ch)) {
        return false;
    }
    if AMBIGUOUS_TWO_CHAR.contains(&alias) {
        return true;
    }
    next.is_some_and(|ch| VENUE_SUFFIXES.contains(&ch))
}

fn group(gazetteer: &Gazetteer, texts: &[u32]) -> Vec<KeyGroup> {
    let mut groups: Vec<KeyGroup> = Vec::new();
    for (slot, &text_index) in texts.iter().enumerate() {
        let key = gazetteer.alias_texts[text_index as usize].key;
        match groups.last_mut() {
            Some(last) if last.key == key => last.end = slot as u32 + 1,
            _ => groups.push(KeyGroup {
                key,
                start: slot as u32,
                end: slot as u32 + 1,
            }),
        }
    }
    // aliases are globally sorted by key, so a context subset is too.
    groups.sort_by_key(|group| group.key);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_are_contiguous_and_sorted() {
        let gazetteer = crate::model::tests_support::tiny_gazetteer();
        let index = AliasIndex::build(&gazetteer);
        assert!(!index.all_groups.is_empty());
        for window in index.all_groups.windows(2) {
            assert!(window[0].key < window[1].key);
            assert_eq!(window[0].end, window[1].start);
        }
        assert!(!index.context_groups.is_empty());
    }

    #[test]
    fn longest_match_wins() {
        let gazetteer = crate::model::tests_support::tiny_gazetteer();
        let index = AliasIndex::build(&gazetteer);
        let folded = crate::fold::fold("New York City subway");
        let hits = index.scan(&gazetteer, &folded, false);
        assert_eq!(hits.len(), 1);
        assert_eq!(gazetteer.alias_text(hits[0].text as usize), "new york");
    }

    #[test]
    fn context_view_ignores_cities() {
        let gazetteer = crate::model::tests_support::tiny_gazetteer();
        let index = AliasIndex::build(&gazetteer);
        let folded = crate::fold::fold("New York");
        let hits = index.scan(&gazetteer, &folded, true);
        assert!(hits.is_empty());
    }

    #[test]
    fn chinese_boundary_rules() {
        let allow = |text: &str, alias: &str| {
            let folded = crate::fold::fold(text);
            let bytes = folded.as_bytes();
            let start = folded.find(alias).expect("别名必须出现");
            !alias_rejected(bytes, start, start + alias.len(), alias, true)
        };
        assert!(allow("中山市事故", "中山"));
        assert!(allow("中山区政府", "中山"));
        assert!(!allow("中山路发生拥堵", "中山"));
        assert!(!allow("中山公园", "中山"));
        assert!(!allow("中山", "中山"));
        assert!(!allow("长安街", "长安"));
        assert!(allow("纽约市长", "纽约"));
        assert!(!allow("纽约时报报道", "纽约"));
        assert!(!allow("华盛顿邮报评论", "华盛顿"));
        assert!(!allow("新华社发布", "新华"));
        assert!(!allow("人民日报社论", "人民"));
        assert!(allow("巴黎圣母院", "巴黎"));
    }

    #[test]
    fn latin_media_suffix_rules() {
        let reject = |text: &str, alias: &str| {
            let folded = crate::fold::fold(text);
            let bytes = folded.as_bytes();
            let start = folded.find(alias).expect("别名必须出现");
            alias_rejected(bytes, start, start + alias.len(), alias, false)
        };
        assert!(reject("New York Times reports", "new york"));
        assert!(reject("Washington Post analysis", "washington"));
        assert!(!reject("New York subway", "new york"));
        assert!(!reject("Washington announces", "washington"));
    }
}
