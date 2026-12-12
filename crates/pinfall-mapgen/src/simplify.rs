//! 自研 Douglas–Peucker 环简化。
//!
//! 不引入 GIS 依赖：只按点到线段距离递归剔除共线/近共线顶点，
//! 容差远小于一个母网格（0.125°），不改变栅格化语义。

use crate::dataset::Point;

/// 简化闭合环；返回仍为闭合环。退化输入原样返回。
pub fn simplify_ring(ring: &[Point], tolerance: f64) -> Vec<Point> {
    if ring.len() < 4 || tolerance <= 0.0 {
        return ring.to_vec();
    }
    let mut open: Vec<Point> = ring[..ring.len() - 1].to_vec();
    if open.len() < 3 {
        return ring.to_vec();
    }
    let last = open.len() - 1;
    let mut keep = vec![false; open.len()];
    keep[0] = true;
    keep[last] = true;
    let mut stack = vec![(0usize, last)];
    while let Some((first, last)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let mut worst = 0.0;
        let mut worst_index = first;
        for index in first + 1..last {
            let distance = point_segment_distance(open[index], open[first], open[last]);
            if distance > worst {
                worst = distance;
                worst_index = index;
            }
        }
        if worst > tolerance {
            keep[worst_index] = true;
            stack.push((first, worst_index));
            stack.push((worst_index, last));
        }
    }
    open = open
        .into_iter()
        .zip(&keep)
        .filter_map(|(point, keep)| keep.then_some(point))
        .collect();
    if open.len() < 3 {
        return ring.to_vec();
    }
    let first = open[0];
    open.push(first);
    open
}

/// 点到线段的最短距离（平面近似，单位为度）。
fn point_segment_distance(point: Point, start: Point, end: Point) -> f64 {
    let dx = end.lon - start.lon;
    let dy = end.lat - start.lat;
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return ((point.lon - start.lon).powi(2) + (point.lat - start.lat).powi(2)).sqrt();
    }
    let t = (((point.lon - start.lon) * dx + (point.lat - start.lat) * dy) / length_squared)
        .clamp(0.0, 1.0);
    let px = start.lon + t * dx;
    let py = start.lat + t * dy;
    ((point.lon - px).powi(2) + (point.lat - py).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(lon: f64, lat: f64) -> Point {
        Point { lon, lat }
    }

    #[test]
    fn removes_collinear_vertices() {
        let ring = vec![
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(2.0, 0.0),
            point(2.0, 2.0),
            point(0.0, 2.0),
            point(0.0, 0.0),
        ];
        let simplified = simplify_ring(&ring, 0.001);
        assert_eq!(
            simplified,
            vec![
                point(0.0, 0.0),
                point(2.0, 0.0),
                point(2.0, 2.0),
                point(0.0, 2.0),
                point(0.0, 0.0),
            ]
        );
    }

    #[test]
    fn keeps_closed_and_tolerates_degenerate_input() {
        let triangle = vec![
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(0.0, 1.0),
            point(0.0, 0.0),
        ];
        assert_eq!(simplify_ring(&triangle, 0.5).len(), 4);
        assert_eq!(simplify_ring(&triangle, 0.0), triangle);
        assert!(simplify_ring(&[point(0.0, 0.0)], 0.1).len() == 1);
    }

    #[test]
    fn zero_length_segment_distance_is_point_distance() {
        assert!(
            (point_segment_distance(point(3.0, 4.0), point(0.0, 0.0), point(0.0, 0.0)) - 5.0).abs()
                < 1e-12
        );
    }
}
