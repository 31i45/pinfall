//! 确定性序列化：4 位小数、紧凑或缩进一致的 canonical JSON、摘要计算。
//!
//! 禁止在 workspace 中启用 `serde_json` 的 `preserve_order`：对象键依赖默认 BTreeMap
//! 提供字典序，这是字节级可复现的前提。

use serde::Serialize;

use crate::error::Result;
use crate::heat::HeatField;

/// 量化精度：10^-4。
pub const QUANTUM: f64 = 10_000.0;

/// 把浮点量化到 4 位小数；非有限值原样返回，由校验阶段拒绝。
pub fn round4(value: f32) -> f32 {
    if !value.is_finite() {
        return value;
    }
    let scaled = f64::from(value) * QUANTUM;
    (scaled.round() / QUANTUM) as f32
}

/// 判断浮点是否已经量化到 4 位小数。
pub fn is_quantized(value: f32) -> bool {
    value.is_finite() && round4(value).to_bits() == value.to_bits()
}

/// 以 4 位小数精度序列化 `f32` 的 serde 适配器。
///
/// 输出为 f64 文本，因此 0.1000 会打印成最短等价形式 `0.1`；精度仍由量化保证。
pub mod serde_f32_4dp {
    use super::QUANTUM;
    use serde::{Deserialize, Deserializer, Serializer};

    /// 序列化：先提升到 f64 再量化，保证文本精确到 4 位小数。
    pub fn serialize<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
        let rounded = (f64::from(*value) * QUANTUM).round() / QUANTUM;
        serializer.serialize_f64(rounded)
    }

    /// 在收窄到 f32 前拒绝超过四位小数的输入，避免非法精度被舍入后通过校验。
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        let raw = f64::deserialize(deserializer)?;
        let scaled = raw * QUANTUM;
        if raw.is_finite() && scaled.is_finite() {
            let quantized = scaled.round() / QUANTUM;
            if raw != quantized {
                return Err(serde::de::Error::custom(format!(
                    "NotQuantized: {raw} has more than four decimal places"
                )));
            }
        }
        Ok(raw as f32)
    }
}

fn canonical_value<T: Serialize>(value: &T) -> Result<serde_json::Value> {
    Ok(serde_json::to_value(value)?)
}

/// 紧凑 canonical JSON（单行、对象键字典序）。
pub fn to_canonical_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(&canonical_value(value)?)?)
}

/// 缩进 canonical JSON（2 空格、对象键字典序），用于夹具与人工审查。
pub fn to_canonical_json_pretty<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string_pretty(&canonical_value(value)?)?)
}

/// canonical JSON 的 SHA256 十六进制摘要，用于配置哈希与快照指纹。
pub fn canonical_digest<T: Serialize>(value: &T) -> Result<String> {
    use std::fmt::Write as _;

    use sha2::{Digest, Sha256};

    let text = to_canonical_json(value)?;
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest.as_slice() {
        write!(out, "{byte:02x}").expect("向 String 写入不会失败");
    }
    Ok(out)
}

/// 断言 HeatField 满足规范；违反即 panic，用于测试与调试入口。
///
/// # Panics
/// 当字段越界、未量化或集合未按规范排序时 panic。
#[track_caller]
pub fn assert_canonical(field: &HeatField) {
    if let Err(err) = field.validate() {
        panic!("HeatField 不符合规范：{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_rounds_to_four_decimals() {
        assert_eq!(round4(0.123_456_78), 0.1235);
        assert!(is_quantized(0.1235));
        assert!(!is_quantized(0.123_456_78));
        assert!(!is_quantized(f32::NAN));
    }

    #[test]
    fn json_is_key_sorted_and_stable() {
        #[derive(Serialize)]
        struct Sample {
            zeta: f32,
            alpha: u32,
        }

        let text = to_canonical_json(&Sample {
            zeta: 0.5,
            alpha: 7,
        })
        .expect("序列化");
        assert_eq!(text, r#"{"alpha":7,"zeta":0.5}"#);
    }

    #[test]
    fn digest_changes_with_content() {
        #[derive(Serialize)]
        struct Sample {
            value: u32,
        }

        let first = canonical_digest(&Sample { value: 1 }).expect("摘要");
        let second = canonical_digest(&Sample { value: 2 }).expect("摘要");
        assert_eq!(first.len(), 64);
        assert_ne!(first, second);
    }
}
