//! 关键词统计结果：词项、频次与突增。

use serde::{Deserialize, Serialize};

use crate::ids::PlaceId;
use crate::lang::Lang;
use crate::time::Window;

/// 单个关键词的窗口统计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeywordSummary {
    /// 展示词项：中文为原词；英文为窗口内出现次数最多的表层词形
    /// （统计口径与去重仍按词干进行）。
    pub term: String,
    /// 词项语言。
    pub lang: Lang,
    /// 窗口内出现次数。
    pub tf: u32,
    /// 出现该词的文档数。
    pub df: u32,
    /// 语料内 TF-IDF。
    #[serde(with = "crate::serde_f32_4dp")]
    pub tf_idf: f32,
    /// 相对 28 天基线的突增率（0 表示无突增）。
    #[serde(with = "crate::serde_f32_4dp")]
    pub burst: f32,
    /// 该词出现的地点，按稳定序排列。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<PlaceId>,
}

/// 一个窗口的全部关键词结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeywordSet {
    /// 统计窗口。
    pub window: Window,
    /// 关键词，按 TF-IDF、突增、词项稳定序排列。
    pub keywords: Vec<KeywordSummary>,
    /// 流水线与离线夹具使用的逐关键词、逐地点 TF；顺序与 `keywords` 一致，
    /// 每对 `(PlaceId, tf)` 按地点稳定序排列。`HeatField` 只含摘要，不包含此中间量。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub place_tf: Vec<Vec<(PlaceId, u32)>>,
}

impl KeywordSet {
    /// 合法空集：窗口内没有任何可用关键词。
    pub fn empty(window: Window) -> Self {
        Self {
            window,
            keywords: Vec::new(),
            place_tf: Vec::new(),
        }
    }

    /// 地点局部词频；没有中间统计的外部实现返回 `None`，不得拿全局 TF 冒充。
    pub fn local_tf(&self, keyword_index: u32, place: &PlaceId) -> Option<u32> {
        usize::try_from(keyword_index)
            .ok()
            .and_then(|index| self.place_tf.get(index))
            .and_then(|counts| counts.iter().find(|(candidate, _)| candidate == place))
            .map(|(_, tf)| *tf)
    }

    /// 按 `HeatCell::top_keywords` 中记录的下标取词项。
    pub fn term(&self, index: u32) -> Option<&KeywordSummary> {
        usize::try_from(index)
            .ok()
            .and_then(|slot| self.keywords.get(slot))
    }
}
