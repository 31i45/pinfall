//! 人工预览：headless 渲染三帧 PNG（空闲、爆发、稳定），不创建窗口。

use std::path::{Path, PathBuf};

use pinfall_render::{Camera, DotMap, HeadlessRenderer, HeatScene, Theme};
use pinfall_types::HeatField;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let theme = Theme::embedded()?;

    // 优先用 S5 真实资产；缺失时才退回 10° 样例，便于联调与人工比对。
    let real_grid = root.join("assets/world.grid.v1.bin");
    let grid_path = if real_grid.is_file() {
        real_grid
    } else {
        root.join("fixtures/world.grid.sample.bin")
    };
    let mut map = DotMap::load_path(&grid_path)?;
    map.select_level(1_280.0)?;
    println!(
        "grid {} -> {}‰/格，{} 个陆地点",
        grid_path.display(),
        map.cell_deg_milli(),
        map.dots().len()
    );

    let heat_path = root.join("fixtures/heatfield.v3.sample.json");
    let heat_json = std::fs::read_to_string(&heat_path)?;
    let field: HeatField = serde_json::from_str(&heat_json)?;
    field.validate()?;
    println!(
        "loaded {} heat cells ({}), level {:.1}° per cell",
        field.cells.len(),
        heat_path.display(),
        f32::from(map.cell_deg_milli()) / 1_000.0
    );

    let output =
        PathBuf::from(std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| String::from("target")))
            .join("preview");
    std::fs::create_dir_all(&output)?;

    let mut renderer = HeadlessRenderer::with_theme(1_280, 720, 1.0, theme.clone())?;
    let mut camera = Camera::new(renderer.viewport());
    camera.set_zoom(2.0)?;
    let first = field.cells.first().ok_or("示例热度场为空")?;
    camera.center_on(first.lat, first.lon);
    let scene = HeatScene::new(&map, None, &field, theme.motion, 0.0)?;

    let idle = renderer.snapshot(&map, None, &camera, 0.0)?;
    let idle_path = output.join("idle.png");
    idle.write_png(&idle_path)?;

    let erupting = renderer.snapshot(&map, Some(&scene), &camera, 120.0)?;
    let erupting_path = output.join("erupting.png");
    erupting.write_png(&erupting_path)?;

    let settled = renderer.snapshot(&map, Some(&scene), &camera, 1_200.0)?;
    let settled_path = output.join("settled.png");
    settled.write_png(&settled_path)?;

    println!(
        "idle      -> {} ({:.5})",
        idle_path.display(),
        idle.mean_luminance()
    );
    println!(
        "erupting  -> {} ({:.5})",
        erupting_path.display(),
        erupting.mean_luminance()
    );
    println!(
        "settled   -> {} ({:.5})",
        settled_path.display(),
        settled.mean_luminance()
    );

    // 全球俯瞰：切回 1° 档，1280×640 整幅世界，用于与 index-0 视觉比对。
    map.select_level(640.0)?;
    let mut overview = HeadlessRenderer::with_theme(1_280, 640, 1.0, theme)?;
    let overview_camera = Camera::new(overview.viewport());
    let world = overview.snapshot(&map, None, &overview_camera, 0.0)?;
    let world_path = output.join("world.png");
    world.write_png(&world_path)?;
    println!(
        "world {}‰ -> {} ({:.5}, {} 点)",
        map.cell_deg_milli(),
        world_path.display(),
        world.mean_luminance(),
        map.dots().len()
    );
    Ok(())
}
