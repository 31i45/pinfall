//! Pinfall 应用外壳（Session S7）。
//!
//! 一个常驻桌面、克制低干扰的观看面：单一窗口的地图主窗 + 悬停浮现 + 点击检查器 +
//! 系统托盘 + 桌面浮窗。回放、窗口对比、历史曲线与导出只在 CLI 提供。
//!
//! 数据只通过 [`pinfall_types::HeatFieldSource`]（快照）注入，UI 不依赖 pipeline。

pub mod i18n;
pub mod settings;
pub mod source;

mod app;
mod error;
mod fonts;
mod freshness;
mod grid_asset;
mod live_boot;
mod map_gpu;
mod refresh;
mod source_status;
mod windows;

pub use app::{PinfallApp, RunOptions, run};
pub use source::{DemoSource, FileSource};
