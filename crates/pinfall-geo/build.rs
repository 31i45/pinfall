//! 把 `assets/gazetteer.v1.bin` 嵌入库中。
//!
//! 开发构建允许暂时缺资产，以便引导 `geo-prep`；发布构建必须携带非空正式资产。
//! 从 release 模式引导 `geo-prep` 时，需显式设置 `PINFALL_GAZETTEER_BOOTSTRAP=1`。

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let asset = manifest.join("../../assets/gazetteer.v1.bin");
    println!("cargo:rerun-if-changed={}", asset.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PINFALL_GAZETTEER_BOOTSTRAP");

    let has_asset = std::fs::metadata(&asset)
        .map(|metadata| metadata.is_file() && metadata.len() > 0)
        .unwrap_or(false);
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let bootstrap = std::env::var("PINFALL_GAZETTEER_BOOTSTRAP").as_deref() == Ok("1");

    let source = if has_asset {
        let path = asset.canonicalize().expect("规范化地名库路径失败");
        let literal = format!("{:?}", path.to_string_lossy());
        format!("pub static GAZETTEER_BIN: &[u8] = include_bytes!({literal});\n")
    } else if !release || bootstrap {
        println!(
            "cargo:warning=地名库 {} 缺失或为空，当前仅用于 geo-prep 引导构建",
            asset.display()
        );
        "pub static GAZETTEER_BIN: &[u8] = &[];\n".to_owned()
    } else {
        panic!(
            "发布构建缺少非空地名库：{}。请先生成 assets/gazetteer.v1.bin；若正在引导 geo-prep 自身，请显式设置 PINFALL_GAZETTEER_BOOTSTRAP=1",
            asset.display()
        );
    };

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("gazetteer_bin.rs");
    std::fs::write(out, source).expect("写入嵌入资产源码失败");
}
