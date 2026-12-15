//! 生成 `fixtures/heat/*.json` 金样与离线 cassette 的热度场。
//!
//! 运行：`cargo run -p pinfall-heat --example gen_heat_fixtures`
//!
//! 金样由 `to_canonical_json_pretty` 产出并追加一个换行（POSIX 文本文件）；
//! 集成测试按字节比较，任何算法改动都必须重跑本示例并审阅差异。
//! cassette 保留已记录的采集、规范化、锚定和关键词阶段，仅以空基线重算热度场。

use std::fs;
use std::path::{Path, PathBuf};

use pinfall_heat::{compute, scenarios};
use pinfall_types::{
    AnchoredDocument, Baseline, HeatConfig, HeatInput, KeywordSet, Window, to_canonical_json_pretty,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/heat");
    fs::create_dir_all(&directory)?;

    let config = scenarios::config();
    let scenarios: [(&str, pinfall_types::HeatInput); 3] = [
        ("erupt", scenarios::erupting()),
        ("steady", scenarios::steady()),
        ("migration", scenarios::migration()),
    ];

    for (name, input) in scenarios {
        let field = compute(&input, &config)?;
        let json = to_canonical_json_pretty(&field)?;
        let path = directory.join(format!("{name}.json"));
        fs::write(&path, format!("{json}\n"))?;
        println!("已写入 {}", path.display());
    }

    let cassette = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../pinfall-pipeline/fixtures/offline/cassette.json");
    regenerate_cassette(&cassette, &config)?;
    println!("已写入 {}", cassette.display());
    Ok(())
}

fn regenerate_cassette(path: &Path, config: &HeatConfig) -> Result<(), Box<dyn std::error::Error>> {
    let raw = fs::read_to_string(path)?;
    let cassette: serde_json::Value = serde_json::from_str(&raw)?;
    let mut keywords = serde_json::from_value::<KeywordSet>(cassette["keywords"].clone())?;
    if keywords.place_tf.is_empty() {
        // 旧合成 cassette 没有中间量；把原先每个关联地点使用全局 TF 的意图显式记录下来。
        keywords.place_tf = keywords
            .keywords
            .iter()
            .map(|keyword| {
                keyword
                    .places
                    .iter()
                    .cloned()
                    .map(|place| (place, keyword.tf))
                    .collect()
            })
            .collect();
    }
    let input = HeatInput {
        window: serde_json::from_value::<Window>(cassette["window"].clone())?,
        docs: serde_json::from_value::<Vec<AnchoredDocument>>(cassette["anchored"].clone())?,
        keywords,
        baseline: Baseline::default(),
        provenance: pinfall_types::ProvenanceInput::default(),
    };
    let keywords_json = to_canonical_json_pretty(&input.keywords)?;
    let field = to_canonical_json_pretty(&compute(&input, config)?)?;
    let keyword_start = raw
        .find("\n  \"keywords\": {")
        .map(|index| index + 1)
        .expect("cassette 必须包含 keywords 段");
    assert_eq!(raw[raw.rfind('}').expect("cassette 根对象")..].trim(), "}");

    let mut output = String::with_capacity(raw.len() + keywords_json.len() + field.len());
    output.push_str(&raw[..keyword_start]);
    push_root_section(&mut output, "keywords", &keywords_json, true);
    push_root_section(&mut output, "heatfield", &field, false);
    output.push_str("}\n");
    fs::write(path, output)?;
    Ok(())
}

fn push_root_section(output: &mut String, name: &str, json: &str, trailing_comma: bool) {
    let lines: Vec<&str> = json.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if index == 0 {
            output.push_str(&format!("  \"{name}\": "));
        } else {
            output.push_str("  ");
        }
        output.push_str(line);
        if trailing_comma && index + 1 == lines.len() {
            output.push(',');
        }
        output.push('\n');
    }
}
