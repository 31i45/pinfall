//! 渲染层错误：资产、主题、热度、GPU 与回读失败都显式暴露，禁止静默降级。

use std::path::PathBuf;

/// 渲染层统一错误。
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    /// PFGRID 资产解码失败（魔数、版本、长度、位图一致性）。
    #[error("地图资产解析失败：{0}")]
    GridAsset(String),

    /// PFGRID 文件布局不符合 v1 契约（档位表、偏移、连续载荷）。
    #[error("地图资产布局非法：{0}")]
    GridLayout(String),

    /// 档位几何不满足等距圆柱投影（宽高必须精确覆盖 360° × 180°）。
    #[error("地图档位几何非法：{0}")]
    GridGeometry(String),

    /// 国家表缺失、非法或索引越界。
    #[error("国家表非法：{0}")]
    CountryTable(String),

    /// 主题令牌解析或取值非法。
    #[error("主题非法：{0}")]
    Theme(String),

    /// 热度场未通过契约校验。
    #[error("热度场非法：{0}")]
    HeatField(String),

    /// 热度地点在网格中找不到任何陆格。
    #[error("热度地点 {place} 无法落到任何陆格")]
    HeatNotOnLand {
        /// 地点调试标记，例如 `city:1850147`。
        place: String,
    },

    /// 热度场景由另一份网格档位构建，点索引不再可靠。
    #[error("热度场景与地图档位不匹配（场景 {scene_deg_milli}‰，地图 {map_deg_milli}‰）")]
    SceneMapMismatch {
        /// 场景构建时的单格边长（千分之一度）。
        scene_deg_milli: u16,
        /// 渲染时地图的档位边长（千分之一度）。
        map_deg_milli: u16,
    },

    /// 视口尺寸或设备像素比非法。
    #[error("无效视口：{0}")]
    InvalidViewport(String),

    /// 渲染目标必须使用 sRGB 格式，否则颜色空间无法正确呈现。
    #[cfg(feature = "gpu")]
    #[error("渲染目标格式 {0:?} 不是 sRGB")]
    UnsupportedTargetFormat(wgpu::TextureFormat),

    /// 没有可用的 GPU 适配器。
    #[error("没有可用的 wgpu 适配器：{0}")]
    NoAdapter(String),

    /// 创建设备失败。
    #[error("wgpu 设备创建失败：{0}")]
    Device(String),

    /// GPU 回读失败（映射、轮询或尺寸不符）。
    #[error("GPU 回读失败：{0}")]
    Readback(String),

    /// PNG 编码失败。
    #[error("PNG 编码失败：{0}")]
    Png(String),

    /// 文件读写失败。
    #[error("IO 错误 {path}：{source}")]
    Io {
        /// 出错路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: std::io::Error,
    },
}

/// 渲染层结果类型。
pub type Result<T> = std::result::Result<T, RenderError>;

/// 附带路径的 IO 错误构造，便于直接指出是哪份资产出问题。
pub(crate) fn io_error(path: impl Into<PathBuf>, source: std::io::Error) -> RenderError {
    RenderError::Io {
        path: path.into(),
        source,
    }
}
