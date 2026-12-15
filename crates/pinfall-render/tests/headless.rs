//! headless wgpu 视觉回归与性能基线。

use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use chrono::{TimeZone, Utc};
use pinfall_render::{Camera, DotMap, HeadlessRenderer, HeatScene, Motion, Theme, Viewport};
use pinfall_types::{
    Breakdown, CityId, GRID_VERSION, Granularity, GridAsset, GridLevel, HeatCell, HeatField,
    HotState, PlaceId, Projection, Trend, Window,
};

/// GPU 测试串行执行：多个 1080p 设备并行会互相抢占，干扰帧时间基线。
static GPU_LOCK: Mutex<()> = Mutex::new(());

fn gpu_guard() -> MutexGuard<'static, ()> {
    GPU_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn window() -> Window {
    let end = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .expect("固定时刻");
    Window::ending_at(end, Granularity::Day).expect("合法窗口")
}

fn all_land_map(width: u16, height: u16, cell_deg_milli: u16) -> DotMap {
    let level = all_land_level(width, height, cell_deg_milli);
    let asset = GridAsset {
        version: GRID_VERSION,
        projection: Projection::Equirectangular,
        levels: vec![level],
    };
    DotMap::from_asset(asset).expect("合法资产")
}

fn all_land_level(width: u16, height: u16, cell_deg_milli: u16) -> GridLevel {
    let mut level = GridLevel::blank(width, height, cell_deg_milli).expect("合法网格");
    for y in 0..height {
        for x in 0..width {
            level.set_land(x, y).expect("合法坐标");
        }
    }
    level
}

fn breakdown() -> Breakdown {
    Breakdown {
        coverage: 0.5,
        sources: 0.5,
        velocity: 0.5,
        recency: 0.5,
        concentration: 0.5,
        coverage_raw: 10,
        sources_raw: 3,
        velocity_z: 1.0,
        concentration_raw: 0.3,
    }
}

fn heat_cell(id: i64, lat: f32, lon: f32, heat: f32, state: HotState) -> HeatCell {
    HeatCell {
        place: PlaceId::City(CityId::new(id).expect("合法城市")),
        name_en: format!("City{id}"),
        name_zh: format!("城{id}"),
        lat,
        lon,
        heat,
        raw_score: 10.0,
        breakdown: breakdown(),
        baseline: pinfall_types::CellBaseline {
            windows: 28,
            zero_windows: 0,
            mean_coverage: 10.0,
            std_coverage: 1.0,
            state_basis: pinfall_types::StateBasis::Statistical,
            z_saturated: false,
        },
        degenerate_components: Vec::new(),
        top_keywords: Vec::new(),
        state,
        trend: Trend::Up,
        doc_count: 10,
        independent_sources: 3,
    }
}

fn heat_field(cells: Vec<HeatCell>) -> HeatField {
    let mut field = HeatField {
        schema: HeatField::SCHEMA,
        algo_version: "heat-0.4.0+geo-0.3.0+kw-0.2.0+src-0.1.0".to_owned(),
        window: window(),
        generated_at: Utc::now(),
        provenance: pinfall_types::Provenance {
            input_documents: 10,
            publishers: 3,
            unanchored_documents: 0,
            deduplicated_documents: 0,
            gdelt_batches_observed: 0,
            gdelt_batches_expected: None,
            normalization: pinfall_types::Normalization::MinMax,
            time_quality: pinfall_types::TimeQualityDistribution {
                precisely_published: 10,
                day_only: 0,
                batch_only: 0,
            },
            baseline_windows: 28,
            min_history_windows: 14,
            sustained_windows_reachable: true,
        },
        cells,
        keywords: Vec::new(),
    };
    pinfall_types::sort_cells(&mut field.cells);
    field.validate().expect("测试热度场必须合法");
    field
}

fn centered_camera(renderer: &HeadlessRenderer, map: &DotMap, x: u16, y: u16) -> Camera {
    let mut camera = Camera::new(renderer.viewport());
    camera.set_zoom(2.0).expect("合法缩放");
    let (lat, lon) = map.level().cell_center(x, y).expect("合法坐标");
    camera.center_on(lat, lon);
    camera
}

#[test]
fn visual_regression_three_known_inputs() {
    let _guard = gpu_guard();
    let mut renderer = HeadlessRenderer::new(640, 360, 1.0).expect("headless 设备");
    let map = all_land_map(36, 18, 10_000);
    let camera = centered_camera(&renderer, &map, 18, 9);
    let theme = Theme::embedded().expect("主题");
    let motion = theme.motion;

    let idle = renderer.snapshot(&map, None, &camera, 0.0).expect("空闲帧");

    let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
    let low_field = heat_field(vec![heat_cell(1, lat, lon, 0.25, HotState::Sustained)]);
    let low_scene = HeatScene::new(&map, None, &low_field, motion, 0.0).expect("低热场景");
    let low = renderer
        .snapshot(&map, Some(&low_scene), &camera, 0.0)
        .expect("低热帧");

    let high_field = heat_field(vec![heat_cell(2, lat, lon, 0.95, HotState::Sustained)]);
    let high_scene = HeatScene::new(&map, None, &high_field, motion, 0.0).expect("高热场景");
    let high = renderer
        .snapshot(&map, Some(&high_scene), &camera, 0.0)
        .expect("高热帧");

    let center = (640 / 2, 360 / 2);
    let idle_pixel = idle.pixel(center.0, center.1);
    let low_pixel = low.pixel(center.0, center.1);
    let high_pixel = high.pixel(center.0, center.1);

    println!(
        "visual baseline: idle={:.5} low={:.5} high={:.5}",
        idle.mean_luminance(),
        low.mean_luminance(),
        high.mean_luminance()
    );
    println!("center pixels: idle={idle_pixel:?} low={low_pixel:?} high={high_pixel:?}");

    assert!(
        (0.0001..0.08).contains(&idle.mean_luminance()),
        "空闲帧平均亮度越界：{}",
        idle.mean_luminance()
    );
    assert!(
        idle.mean_luminance() < low.mean_luminance(),
        "低热帧必须更亮"
    );
    assert!(
        low.mean_luminance() < high.mean_luminance(),
        "高热帧必须更亮"
    );
    assert!(
        (0.001..0.10).contains(&low.mean_luminance()),
        "低热帧平均亮度越界：{}",
        low.mean_luminance()
    );
    assert!(
        (0.002..0.15).contains(&high.mean_luminance()),
        "高热帧平均亮度越界：{}",
        high.mean_luminance()
    );

    assert!(
        idle_pixel[1] > idle_pixel[0] && idle_pixel[1] > idle_pixel[2],
        "空闲点必须保持青绿色：{idle_pixel:?}"
    );
    // 低热点 0.25 经 h^0.45 压缩后落到 ramp 中段（约 #AD5732），叠加 0.76 alpha
    // 与光晕后中心像素应明显亮于空闲点、又明显暗于高热点。数值按新 ramp 手算，
    // 无 GPU 沙箱无法回读，需在 Windows 真机重新基线。
    assert!(
        (110..200).contains(&low_pixel[0]) && (55..130).contains(&low_pixel[1]),
        "低热点中心像素越界：{low_pixel:?}"
    );
    assert!(
        low_pixel[0] > idle_pixel[0],
        "低热点必须比空闲点更暖更亮：{low_pixel:?} vs {idle_pixel:?}"
    );
    assert!(
        high_pixel[0] > 200 && (90..180).contains(&high_pixel[1]) && high_pixel[2] < 120,
        "高热点中心像素必须接近 #FF8A4C：{high_pixel:?}"
    );
    assert!(high_pixel[0] > high_pixel[1] && high_pixel[1] > high_pixel[2]);
    assert!(high.mean_luminance() < 0.25);

    let empty_field = heat_field(Vec::new());
    let empty_scene = HeatScene::new(&map, None, &empty_field, motion, 0.0).expect("空场景");
    let empty = renderer
        .snapshot(&map, Some(&empty_scene), &camera, 0.0)
        .expect("空热度帧");
    assert_eq!(empty.rgba(), idle.rgba(), "空热度必须退化为基础点阵");
}

#[test]
fn deterministic_frames_for_same_timeline() {
    let _guard = gpu_guard();
    let mut renderer = HeadlessRenderer::new(480, 270, 1.0).expect("headless 设备");
    let map = all_land_map(36, 18, 10_000);
    let camera = centered_camera(&renderer, &map, 18, 9);
    let theme = Theme::embedded().expect("主题");
    let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
    let field = heat_field(vec![heat_cell(7, lat, lon, 0.8, HotState::Erupting)]);
    let scene = HeatScene::new(&map, None, &field, theme.motion, 1_000.0).expect("场景");
    let first = renderer
        .snapshot(&map, Some(&scene), &camera, 1_130.0)
        .expect("第一帧");
    let second = renderer
        .snapshot(&map, Some(&scene), &camera, 1_130.0)
        .expect("第二帧");
    assert_eq!(first.rgba(), second.rgba(), "同一时刻必须渲染出相同像素");
    assert!(first.mean_luminance() > 0.0);
}

#[test]
fn frame_time_budget_for_360x180_and_200_hotspots() {
    let _guard = gpu_guard();
    let width = 1_920;
    let height = 1_080;
    let mut renderer = HeadlessRenderer::new(width, height, 1.0).expect("headless 设备");
    let adapter = renderer.adapter_info();
    println!(
        "1080p adapter: name={:?} vendor={:#06x} device={:#06x} type={:?} backend={:?}",
        adapter.name, adapter.vendor, adapter.device, adapter.device_type, adapter.backend
    );
    let map = all_land_map(360, 180, 1_000);
    let mut camera = Camera::new(renderer.viewport());
    camera.set_zoom(1.0).expect("合法缩放");

    let mut cells = Vec::with_capacity(200);
    for index in 0..200u16 {
        let x = (index * 7) % 360;
        let y = (index * 11) % 180;
        let (lat, lon) = map.level().cell_center(x, y).expect("合法坐标");
        let state = match index % 4 {
            0 => HotState::Sustained,
            1 => HotState::Heating,
            2 => HotState::Cooling,
            _ => HotState::Erupting,
        };
        cells.push(heat_cell(
            i64::from(index) + 1,
            lat,
            lon,
            ((200 - index) as f32 / 200.0 * 10_000.0).round() / 10_000.0,
            state,
        ));
    }
    let field = heat_field(cells);
    let scene = HeatScene::new(
        &map,
        None,
        &field,
        Theme::embedded().expect("主题").motion,
        0.0,
    )
    .expect("场景");

    for warmup in 0..3 {
        renderer
            .render(&map, Some(&scene), &camera, f64::from(warmup) * 16.0)
            .expect("预热帧");
    }
    renderer.wait_idle().expect("等待 GPU");

    let frames = 20;
    let start = Instant::now();
    for index in 0..frames {
        renderer
            .render(
                &map,
                Some(&scene),
                &camera,
                1_000.0 + f64::from(index) * 16.0,
            )
            .expect("渲染帧");
        renderer.wait_idle().expect("等待 GPU");
    }
    let average_ms = start.elapsed().as_secs_f64() * 1_000.0 / f64::from(frames);
    println!("1080p frame time: {average_ms:.3} ms (360x180, 200 hotspots)");
    if adapter.device_type == wgpu::DeviceType::Cpu {
        println!(
            "1080p hardware frame-time budget: NOT RUN (CPU software adapter; measured {average_ms:.3} ms)"
        );
        return;
    }
    assert!(average_ms < 4.0, "帧时间 {average_ms:.3} ms 超过 4 ms 上限");
}

#[test]
fn rejects_non_srgb_format() {
    let _guard = gpu_guard();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .expect("需要 GPU 适配器");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("pinfall_render.test"),
        ..Default::default()
    }))
    .expect("设备");
    let theme = Theme::embedded().expect("主题");
    let result = pinfall_render::MapRenderer::with_theme(
        &device,
        &queue,
        wgpu::TextureFormat::Rgba8Unorm,
        theme,
    );
    let Err(error) = result else {
        panic!("非 sRGB 目标必须被拒绝");
    };
    assert!(matches!(
        error,
        pinfall_render::RenderError::UnsupportedTargetFormat(_)
    ));
}

#[test]
fn viewport_mismatch_is_explicit() {
    let _guard = gpu_guard();
    let mut renderer = HeadlessRenderer::new(320, 180, 1.0).expect("headless 设备");
    let map = all_land_map(36, 18, 10_000);
    let camera = Camera::new(Viewport::new(640.0, 360.0, 1.0).expect("合法视口"));
    let error = renderer
        .snapshot(&map, None, &camera, 0.0)
        .expect_err("视口不一致必须报错");
    assert!(matches!(
        error,
        pinfall_render::RenderError::InvalidViewport(_)
    ));
}

#[test]
fn scene_from_other_level_is_rejected() {
    let _guard = gpu_guard();
    let mut renderer = HeadlessRenderer::new(320, 180, 1.0).expect("headless 设备");
    let asset = GridAsset {
        version: GRID_VERSION,
        projection: Projection::Equirectangular,
        levels: vec![
            all_land_level(36, 18, 10_000),
            all_land_level(360, 180, 1_000),
        ],
    };
    let mut map = DotMap::from_asset(asset).expect("合法资产");
    assert_eq!(map.cell_deg_milli(), 1_000);
    let camera = Camera::new(renderer.viewport());
    let theme = Theme::embedded().expect("主题");
    let (lat, lon) = map.level().cell_center(180, 90).expect("合法坐标");
    let field = heat_field(vec![heat_cell(9, lat, lon, 0.5, HotState::Heating)]);
    let scene = HeatScene::new(&map, None, &field, theme.motion, 0.0).expect("场景");
    map.select_level(1.0).expect("切换档位");
    assert_eq!(map.cell_deg_milli(), 10_000);
    let error = renderer
        .snapshot(&map, Some(&scene), &camera, 0.0)
        .expect_err("档位变化必须被拒绝");
    assert!(matches!(
        error,
        pinfall_render::RenderError::SceneMapMismatch { .. }
    ));
}

#[test]
fn motion_instant_disables_animation() {
    let _guard = gpu_guard();
    let map = all_land_map(36, 18, 10_000);
    let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
    let field = heat_field(vec![heat_cell(11, lat, lon, 0.6, HotState::Erupting)]);
    let scene = HeatScene::new(&map, None, &field, Motion::instant(), 0.0).expect("场景");
    let sample = scene.sample(0.0);
    assert_eq!(sample.len(), 1);
    assert!((sample[0].alpha - 1.0).abs() < 1e-6);
    assert!((sample[0].scale - 1.0).abs() < 1e-6);
    assert!(sample[0].lift_px.abs() < 1e-6);
}
