//! 首字符分桶 + 最长匹配。
//!
//! 资产中的别名已按 `(前 3 字节, 字节长度降序, 文本)` 排序；运行时只需为每个
//! 分桶记录区间，即可在 O(log 桶数 + 桶内候选数) 内找到当前位置的最长命中。
//! 不构建 Aho-Corasick 自动机，加载快、内存小、结果确定。

use crate::fold::{boundary_ok, bucket_key, char_len};
use crate::model::{AliasTarget, Gazetteer, TEXT_CJK};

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
                        if boundary_ok(bytes, position, end, text.flags & TEXT_CJK != 0) {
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
}
