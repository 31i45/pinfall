//! Pinfall 地理层：地名库预处理、地点锚定与消歧（Session S2）。
//!
//! 契约见 `docs/contracts.md`：
//! - [`Gazetteer`] 是只读地名库，由 `geo-prep` 从 GeoNames + Natural Earth 生成；
//! - [`GazetteerAnchorer`] 实现 [`pinfall_types::PlaceAnchorer`]，纯函数式、无网络；
//! - 置信度低于 0.5 的城市一律上卷到国家，`method` 字段保留解释依据。

pub mod anchor;
pub mod error;
pub mod fold;
pub mod matcher;
pub mod model;
pub mod prep;

pub use anchor::GazetteerAnchorer;
pub use error::{GeoError, GeoResult};
pub use fold::fold;
pub use model::{
    Admin1Record, AliasEntry, AliasTarget, AliasText, CityRecord, CountryRecord, GAZETTEER_SCHEMA,
    Gazetteer,
};

include!(concat!(env!("OUT_DIR"), "/gazetteer_bin.rs"));
