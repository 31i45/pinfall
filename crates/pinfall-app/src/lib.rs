//! Pinfall 应用外壳（Session S7）。
//!
//! 一个常驻桌面、克制低干扰的观看面：地图主窗 + 日/周/月时间轴 + 悬停浮现 +
//! 点击检查器 + 系统托盘 + 桌面浮窗 + 窗口对比 + 导出。
//!
//! 数据只通过 [`pinfall_types::HeatFieldSource`]（快照）与 [`source::LibrarySource`]
//! （两窗口对比、导出）注入，UI 不依赖 pipeline。

pub mod i18n;
pub mod settings;
pub mod source;
pub mod theme;

mod app;
mod error;
mod fonts;
mod grid_asset;
mod live_boot;
mod map_gpu;
mod scene;
mod windows;

pub use app::{PinfallApp, RunOptions, run};
pub use source::{DemoSource, FileSource};
