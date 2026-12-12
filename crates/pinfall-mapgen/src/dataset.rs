//! GeoJSON 数据归一化：国家表、环闭合、坐标域校验与 Douglas–Peucker 简化。
//!
//! 只保留栅格化真正需要的几何事实，丢弃全部属性；国家归属由 ISO2 决定
//! （优先 `ISO_A2_EH`，回退 `ISO_A2`，两者都缺省时记为「陆地无国家」）。

use std::collections::BTreeSet;

use geojson::{GeoJson, GeometryValue, Position};
use serde_json::Map;
use serde_json::Value as JsonValue;

use crate::error::{Error, Result};
use crate::simplify::simplify_ring;

/// PFGRID 国家表容量上限（`country_idx` 值域 2..=251）。
pub const COUNTRY_CODE_MAX: usize = 250;

/// 经纬度点（度）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// 经度，`[-180, 180]`。
    pub lon: f64,
    /// 纬度，`[-90, 90]`。
    pub lat: f64,
}

/// 单个多边形：首环为外环，其余为孔（飞地/内海）。
#[derive(Debug, Clone)]
pub struct Polygon {
    /// 各环；每个环首尾点相同。
    pub rings: Vec<Vec<Point>>,
}

/// 一个要素：国家代码（可缺省）与其全部多边形。
#[derive(Debug, Clone)]
pub struct Country {
    /// ISO 3166-1 alpha-2；`None` 表示数据源标记为无国家归属。
    pub iso2: Option<String>,
    /// 数据源标注点（`LABEL_X` / `LABEL_Y`）；通常落在该国境内，缺失为 `None`。
    pub label: Option<Point>,
    /// 多边形集合。
    pub polygons: Vec<Polygon>,
}

impl Country {
    /// 最小可见格使用的代表点：优先数据源标注点，缺失时回退最大多边形的首顶点。
    ///
    /// 回退顺序完全由几何本身决定（面积严格更大者胜，并列取先出现者），
    /// 因此同一份数据必然得到同一个点。
    pub fn anchor(&self) -> Option<Point> {
        if let Some(label) = self.label {
            return Some(label);
        }
        let mut best: Option<(f64, Point)> = None;
        for polygon in &self.polygons {
            let Some(outer) = polygon.rings.first() else {
                continue;
            };
            let Some(first) = outer.first() else {
                continue;
            };
            let mut lon_min = f64::INFINITY;
            let mut lon_max = f64::NEG_INFINITY;
            let mut lat_min = f64::INFINITY;
            let mut lat_max = f64::NEG_INFINITY;
            for point in outer {
                lon_min = lon_min.min(point.lon);
                lon_max = lon_max.max(point.lon);
                lat_min = lat_min.min(point.lat);
                lat_max = lat_max.max(point.lat);
            }
            let area = (lon_max - lon_min) * (lat_max - lat_min);
            if !area.is_finite() {
                continue;
            }
            match best {
                Some((best_area, _)) if best_area >= area => {}
                _ => best = Some((area, *first)),
            }
        }
        best.map(|(_, point)| point)
    }
}

/// 已归一化的国家几何数据集。
#[derive(Debug, Clone)]
pub struct Dataset {
    countries: Vec<String>,
    shapes: Vec<Country>,
}

impl Dataset {
    /// 解析 Natural Earth GeoJSON 文本。
    pub fn parse(text: &str) -> Result<Self> {
        let geojson: GeoJson = text
            .parse()
            .map_err(|error: geojson::Error| Error::Source(format!("GeoJSON 解析失败：{error}")))?;
        let GeoJson::FeatureCollection(collection) = geojson else {
            return Err(Error::Source("顶层对象必须是 FeatureCollection".to_owned()));
        };
        let mut codes = BTreeSet::new();
        let mut shapes = Vec::with_capacity(collection.features.len());
        for (ordinal, feature) in collection.features.iter().enumerate() {
            let (iso2, label) = match feature.properties.as_ref() {
                Some(properties) => (iso2_of(properties), label_of(properties, ordinal)),
                None => (None, None),
            };
            if let Some(code) = &iso2 {
                codes.insert(code.clone());
            }
            let Some(geometry) = &feature.geometry else {
                continue;
            };
            let polygons = match &geometry.value {
                GeometryValue::Polygon { coordinates } => {
                    vec![convert_polygon(coordinates, ordinal)?]
                }
                GeometryValue::MultiPolygon { coordinates } => coordinates
                    .iter()
                    .map(|polygon| convert_polygon(polygon, ordinal))
                    .collect::<Result<Vec<_>>>()?,
                other => {
                    return Err(Error::Source(format!(
                        "要素 #{ordinal} 的几何类型为 {}，只支持 Polygon / MultiPolygon",
                        other.type_name()
                    )));
                }
            };
            shapes.push(Country {
                iso2,
                label,
                polygons,
            });
        }
        if codes.len() > COUNTRY_CODE_MAX {
            return Err(Error::Source(format!(
                "国家表有 {} 项，超过 PFGRID v1 的 {COUNTRY_CODE_MAX} 项上限",
                codes.len()
            )));
        }
        Ok(Self {
            countries: codes.into_iter().collect(),
            shapes,
        })
    }

    /// 国家表：ISO2 严格升序、无重复。
    pub fn countries(&self) -> &[String] {
        &self.countries
    }

    /// 全部国家要素。
    pub fn shapes(&self) -> &[Country] {
        &self.shapes
    }

    /// ISO2 → PFGRID 国家索引原值（`表下标 + 2`）。
    pub fn value_for(&self, iso2: &str) -> Option<u8> {
        let index = self
            .countries
            .binary_search_by(|code| code.as_str().cmp(iso2))
            .ok()?;
        let index = u8::try_from(index).ok()?;
        Some(index + pinfall_types::grid::COUNTRY_BASE)
    }

    /// 顶点总数（测试与诊断用）。
    pub fn vertex_count(&self) -> usize {
        self.shapes
            .iter()
            .flat_map(|shape| &shape.polygons)
            .flat_map(|polygon| &polygon.rings)
            .map(Vec::len)
            .sum()
    }

    /// 对全部环做 Douglas–Peucker 简化，容差单位为度。
    pub fn simplified(&self, tolerance: f64) -> Self {
        let shapes = self
            .shapes
            .iter()
            .map(|shape| Country {
                iso2: shape.iso2.clone(),
                label: shape.label,
                polygons: shape
                    .polygons
                    .iter()
                    .map(|polygon| Polygon {
                        rings: polygon
                            .rings
                            .iter()
                            .map(|ring| simplify_ring(ring, tolerance))
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        Self {
            countries: self.countries.clone(),
            shapes,
        }
    }
}

/// 从属性中挑选 ISO2：`ISO_A2_EH` 优先（修正法国、挪威等 `-99` 的历史遗留）。
fn iso2_of(properties: &Map<String, JsonValue>) -> Option<String> {
    ["ISO_A2_EH", "ISO_A2"]
        .iter()
        .find_map(|key| properties.get(*key).and_then(JsonValue::as_str))
        .filter(|code| is_iso2(code))
        .map(str::to_owned)
}

/// 从属性中读取标注点 `LABEL_X` / `LABEL_Y`。
///
/// 两个值必须同时存在、是有限数并落在经纬度范围内，否则记为缺失（不报错）：
/// 标注点只用于「最小可见格」兜底，不该让属性瑕疵阻断整个构建。
fn label_of(properties: &Map<String, JsonValue>, ordinal: usize) -> Option<Point> {
    let number = |key: &str| -> Option<f64> {
        let value = properties.get(key)?;
        value
            .as_f64()
            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
    };
    let (Some(lon), Some(lat)) = (number("LABEL_X"), number("LABEL_Y")) else {
        return None;
    };
    if !lon.is_finite() || !lat.is_finite() {
        return None;
    }
    if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
        eprintln!("要素 #{ordinal} 的标注点越界（lon={lon}, lat={lat}），按缺失处理");
        return None;
    }
    Some(Point { lon, lat })
}

/// 是否为形如 `CN` 的 ISO2 代码（两位大写 ASCII 字母）。
pub fn is_iso2(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// 归一化单个多边形的各环：校验坐标、闭合环、丢弃无法围出面积的环。
///
/// 湖泊图层复用同一实现，保证水体与陆地几何的归一化语义完全一致。
pub(crate) fn convert_polygon(coordinates: &[Vec<Position>], ordinal: usize) -> Result<Polygon> {
    let mut rings = Vec::with_capacity(coordinates.len());
    for ring in coordinates {
        let mut points = Vec::with_capacity(ring.len());
        for position in ring {
            let position = position.as_slice();
            if position.len() < 2 {
                return Err(Error::Source(format!(
                    "要素 #{ordinal} 含维度不足的坐标 {position:?}"
                )));
            }
            let (lon, lat) = (position[0], position[1]);
            if !lon.is_finite() || !lat.is_finite() {
                return Err(Error::Source(format!("要素 #{ordinal} 含非有限坐标")));
            }
            if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
                return Err(Error::Source(format!(
                    "要素 #{ordinal} 坐标越界：lon={lon}, lat={lat}"
                )));
            }
            points.push(Point { lon, lat });
        }
        // 少于 4 个点无法围出面积，直接丢弃；
        // 首尾未闭合时补上，后续扫描线只处理闭合环。
        if points.len() < 3 {
            continue;
        }
        if points.first() != points.last() {
            let first = points[0];
            points.push(first);
        }
        if points.len() < 4 {
            continue;
        }
        rings.push(points);
    }
    Ok(Polygon { rings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square_geojson() -> &'static str {
        r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": {"ISO_A2_EH": "AA", "ISO_A2": "-99"},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[0,0],[10,0],[10,10],[0,10],[0,0]]]
                    }
                },
                {
                    "type": "Feature",
                    "properties": {"ISO_A2_EH": "-99", "ISO_A2": "-99"},
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[20,20],[21,20],[21,21],[20,21]]]
                    }
                }
            ]
        }"#
    }

    #[test]
    fn parses_countries_and_values() {
        let dataset = Dataset::parse(square_geojson()).expect("合法 GeoJSON");
        assert_eq!(dataset.countries(), &["AA".to_owned()]);
        assert_eq!(
            dataset.value_for("AA"),
            Some(pinfall_types::grid::COUNTRY_BASE)
        );
        assert_eq!(dataset.value_for("ZZ"), None);
        assert_eq!(dataset.shapes().len(), 2);
        assert_eq!(dataset.shapes()[0].iso2.as_deref(), Some("AA"));
        assert_eq!(dataset.shapes()[1].iso2, None);
        // 第二个要素首尾未闭合，解析时必须补齐。
        let ring = &dataset.shapes()[1].polygons[0].rings[0];
        assert_eq!(ring.first(), ring.last());
        assert_eq!(ring.len(), 5);
    }

    #[test]
    fn rejects_out_of_range_coordinates() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature",
            "properties":{"ISO_A2":"AA"},"geometry":{"type":"Polygon",
            "coordinates":[[[181,0],[182,0],[182,1],[181,0]]]}}]}"#;
        assert!(matches!(Dataset::parse(text), Err(Error::Source(_))));
    }

    #[test]
    fn rejects_non_feature_collection() {
        assert!(Dataset::parse("{}").is_err());
        assert!(Dataset::parse("not json").is_err());
    }

    #[test]
    fn simplification_keeps_closed_ring_and_corners() {
        let dataset = Dataset::parse(square_geojson()).expect("合法 GeoJSON");
        let simplified = dataset.simplified(0.01);
        let ring = &simplified.shapes()[0].polygons[0].rings[0];
        assert_eq!(ring.first(), ring.last());
        assert_eq!(ring.len(), 5, "正方形的四个角必须保留");
        assert_eq!(simplified.shapes()[0].label, None);
    }

    #[test]
    fn label_point_is_parsed_and_preferred() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature",
            "properties":{"ISO_A2_EH":"AA","LABEL_X":5.5,"LABEL_Y":6.25},
            "geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}}]}"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let country = &dataset.shapes()[0];
        assert_eq!(
            country.label,
            Some(Point {
                lon: 5.5,
                lat: 6.25
            })
        );
        assert_eq!(country.anchor(), country.label);
    }

    #[test]
    fn anchor_falls_back_to_largest_polygon_first_vertex() {
        // 小多边形在前、大多边形在后：代表点必须取多边形的首顶点（确定且与顺序无关的面积比较）。
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature",
            "properties":{"ISO_A2_EH":"AA"},
            "geometry":{"type":"MultiPolygon","coordinates":[
                [[[0,0],[1,0],[1,1],[0,1],[0,0]]],
                [[[20,20],[30,20],[30,30],[20,30],[20,20]]]
            ]}}]}"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let country = &dataset.shapes()[0];
        assert_eq!(country.label, None);
        assert_eq!(
            country.anchor(),
            Some(Point {
                lon: 20.0,
                lat: 20.0
            })
        );
    }

    #[test]
    fn out_of_range_label_is_treated_as_missing() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature",
            "properties":{"ISO_A2_EH":"AA","LABEL_X":999.0,"LABEL_Y":0.0},
            "geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}}]}"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let country = &dataset.shapes()[0];
        assert_eq!(country.label, None);
        assert_eq!(country.anchor(), Some(Point { lon: 0.0, lat: 0.0 }));
    }
}
