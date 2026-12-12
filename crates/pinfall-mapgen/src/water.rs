//! 水体图层：把 Natural Earth 1:50m `lakes` 归一化为可扣除的湖泊几何。
//!
//! 湖泊不参与国家归属，栅格化时统一覆盖为 `SEA`（0）——即「陆地 = 国家多边形
//! 覆盖且不是水体」。环的归一化（闭合、丢弃退化环、坐标域校验）复用
//! [`crate::dataset`] 的同一份实现，因此水体与国家多边形的几何语义完全一致。

use geojson::{GeoJson, GeometryValue};

use crate::dataset::{Polygon, convert_polygon};
use crate::error::{Error, Result};
use crate::simplify::simplify_ring;

/// 已归一化的水体几何集合（只有几何，没有属性）。
#[derive(Debug, Clone)]
pub struct WaterBodies {
    polygons: Vec<Polygon>,
}

impl WaterBodies {
    /// 空水体：扣除时不做任何修改。
    pub fn empty() -> Self {
        Self {
            polygons: Vec::new(),
        }
    }

    /// 解析 Natural Earth `lakes` GeoJSON，丢弃全部属性。
    pub fn parse(text: &str) -> Result<Self> {
        let geojson: GeoJson = text.parse().map_err(|error: geojson::Error| {
            Error::Source(format!("湖泊 GeoJSON 解析失败：{error}"))
        })?;
        let GeoJson::FeatureCollection(collection) = geojson else {
            return Err(Error::Source(
                "湖泊顶层对象必须是 FeatureCollection".to_owned(),
            ));
        };
        let mut polygons = Vec::with_capacity(collection.features.len());
        for (ordinal, feature) in collection.features.iter().enumerate() {
            let Some(geometry) = &feature.geometry else {
                continue;
            };
            match &geometry.value {
                GeometryValue::Polygon { coordinates } => {
                    polygons.push(convert_polygon(coordinates, ordinal)?);
                }
                GeometryValue::MultiPolygon { coordinates } => {
                    for coordinates in coordinates {
                        polygons.push(convert_polygon(coordinates, ordinal)?);
                    }
                }
                other => {
                    return Err(Error::Source(format!(
                        "湖泊要素 #{ordinal} 的几何类型为 {}，只支持 Polygon / MultiPolygon",
                        other.type_name()
                    )));
                }
            }
        }
        if polygons.is_empty() {
            return Err(Error::Source(
                "湖泊数据里没有任何 Polygon / MultiPolygon 要素".to_owned(),
            ));
        }
        Ok(Self { polygons })
    }

    /// 全部多边形。
    pub fn polygons(&self) -> &[Polygon] {
        &self.polygons
    }

    /// 多边形数量（构建日志用）。
    pub fn len(&self) -> usize {
        self.polygons.len()
    }

    /// 是否没有任何水体。
    pub fn is_empty(&self) -> bool {
        self.polygons.is_empty()
    }

    /// 对全部环做 Douglas–Peucker 简化，容差单位为度。
    pub fn simplified(&self, tolerance: f64) -> Self {
        Self {
            polygons: self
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAKES: &str = r#"{
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "properties": {"name": "Lake A", "scalerank": 0},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0,0],[2,0],[2,2],[0,2]]]
                }
            },
            {
                "type": "Feature",
                "properties": {"name": "Lake B"},
                "geometry": {
                    "type": "MultiPolygon",
                    "coordinates": [
                        [[[10,10],[11,10],[11,11],[10,11],[10,10]]],
                        [[[20,20],[21,20],[21,21],[20,21],[20,20]]]
                    ]
                }
            }
        ]
    }"#;

    #[test]
    fn parses_polygons_and_multipolygons() {
        let lakes = WaterBodies::parse(LAKES).expect("合法湖泊 GeoJSON");
        assert_eq!(lakes.len(), 3);
        assert!(!lakes.is_empty());
        assert_eq!(lakes.polygons()[0].rings[0].len(), 5, "未闭合的环必须补齐");
        assert_eq!(
            lakes.polygons()[0].rings[0].first(),
            Some(&crate::Point { lon: 0.0, lat: 0.0 })
        );
    }

    #[test]
    fn empty_collection_is_rejected() {
        let empty = r#"{"type":"FeatureCollection","features":[]}"#;
        assert!(matches!(WaterBodies::parse(empty), Err(Error::Source(_))));
        assert!(WaterBodies::parse("{}").is_err());
        assert!(WaterBodies::empty().is_empty());
    }

    #[test]
    fn non_areal_geometry_is_rejected() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature",
            "properties":{"name":"river"},"geometry":{"type":"LineString",
            "coordinates":[[0,0],[1,1]]}}]}"#;
        assert!(matches!(WaterBodies::parse(text), Err(Error::Source(_))));
    }

    #[test]
    fn simplification_keeps_closure() {
        let lakes = WaterBodies::parse(LAKES)
            .expect("合法湖泊 GeoJSON")
            .simplified(0.01);
        let ring = &lakes.polygons()[0].rings[0];
        assert_eq!(ring.first(), ring.last());
        assert_eq!(ring.len(), 5, "矩形的四个角必须保留");
    }
}
