//! 应用层错误：所有初始化失败都必须显式上报。

/// 应用组装错误。
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 文件 IO 失败。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 解析失败。
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// 契约层错误（快照校验等）。
    #[error(transparent)]
    Types(#[from] pinfall_types::Error),
    /// 渲染层错误（主题令牌、点阵资产、相机与拾取）。
    #[error(transparent)]
    Render(#[from] pinfall_render::RenderError),
    /// i18n 资产错误。
    #[error(transparent)]
    I18n(#[from] crate::i18n::I18nError),
    /// 设置读写错误。
    #[error(transparent)]
    Settings(#[from] crate::settings::SettingsError),
    /// 指定的点阵资产缺失或路径无效。
    #[error("grid asset not found: {0}")]
    GridAssetMissing(String),
    /// 数据源没有可用窗口。
    #[error("heat field source has no available window")]
    NoWindows,
    /// 本地库打开或读取失败。
    #[error(transparent)]
    Store(#[from] pinfall_store::StoreError),
    /// 导出失败；必须带来源库路径，便于用户判断读的是哪个库。
    #[error("export failed for {store}: {detail}")]
    Export { store: String, detail: String },
    /// 本地库存在但没有任何快照。
    #[error("local store has no snapshot: {0}")]
    EmptyStore(String),
    /// 指定的库文件不存在（不再顺手创建空库，避免在用户目录留下垃圾文件）。
    #[error("local store not found: {0}")]
    MissingStore(String),
    /// 数据路径既不是 HeatField JSON 也不是 Pinfall 库。
    #[error("unsupported data path: {0}（需要 .json、.sqlite 或 .db）")]
    UnsupportedDataPath(String),
    /// wgpu 渲染状态不可用。
    #[error("wgpu render state unavailable")]
    NoWgpu,
}
