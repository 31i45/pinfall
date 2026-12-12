//! 真实新闻语料回归：用 GDELT 批次 `20261211120000.gkg.csv.zip` 的 939 篇锚定文档
//! （已裁掉 geo_hints 与地点名称/坐标，只保留关键词统计所需字段）离线重算关键词，
//! 把「真实数据校准」变成可复现的测试，而不是文档里的手工记录。
//!
//! 语料来源与生成方式见 `docs/sources.md` §7.5；更新语料必须同时更新本文件的期望值。

use std::cmp::Ordering;

use pinfall_keywords::Extractor;
use pinfall_types::{AnchoredDocument, KeywordExtractor, Window, cmp_keywords};
use serde::Deserialize;

const CORPUS: &str = include_str!("../../../fixtures/keywords/news-corpus-20261211.json");

#[derive(Deserialize)]
struct Corpus {
    version: u32,
    window: Window,
    docs: Vec<AnchoredDocument>,
}

fn load() -> Corpus {
    let corpus: Corpus = serde_json::from_str(CORPUS).expect("语料夹具合法");
    assert_eq!(corpus.version, 1, "语料版本变化需要重做期望值");
    corpus
}

#[test]
fn real_batch_produces_expected_top_keywords() {
    let corpus = load();
    assert_eq!(corpus.docs.len(), 939, "语料文档数（真实批次）");
    let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");
    let set = extractor
        .extract(&corpus.docs, &corpus.window)
        .expect("关键词抽取成功");
    let terms: Vec<&str> = set
        .keywords
        .iter()
        .map(|keyword| keyword.term.as_str())
        .collect();
    println!("keywords = {}", terms.len());
    println!("top 30 = {:?}", &terms[..terms.len().min(30)]);

    assert_eq!(terms.len(), 200, "max_terms 与语料规模下的输出条数");
    for pair in set.keywords.windows(2) {
        assert_ne!(
            cmp_keywords(&pair[0], &pair[1]),
            Ordering::Greater,
            "关键词必须按契约排序"
        );
    }
    for keyword in &set.keywords {
        assert!(keyword.df >= 1 && keyword.tf >= keyword.df);
        assert!(keyword.tf_idf >= 0.0 && keyword.burst >= 0.0);
        assert!(!keyword.term.is_empty());
    }

    // 已经修过的噪声不得回潮：日历词、功能词、旧词干。
    for noise in ["year", "day", "two", "dec", "december", "new", "news", "us"] {
        assert!(
            !terms[..30].contains(&noise),
            "{noise} 不应出现在真实批次前 30"
        );
    }
    // 真实议题不能被“宁缺毋滥”式过滤删掉。
    for expected in ["christmas", "monkey", "rate", "japan", "markets"] {
        assert!(
            terms[..30].contains(&expected),
            "{expected} 应留在真实批次前 30"
        );
    }
}
