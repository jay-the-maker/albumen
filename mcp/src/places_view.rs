// SPDX-License-Identifier: Apache-2.0

//! Pins for the Places map, made on the Mac so a phone never has to hold every
//! located photo. A view asks for the pins inside a region and gets at most
//! columns x columns of them. Opening one pin asks for its photo ids.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub path: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// A region as edges, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
}

impl Bounds {
    pub fn contains(&self, point: &Point) -> bool {
        point.latitude >= self.min_lat
            && point.latitude <= self.max_lat
            && point.longitude >= self.min_lon
            && point.longitude <= self.max_lon
    }

    fn valid(&self) -> bool {
        [self.min_lat, self.max_lat, self.min_lon, self.max_lon]
            .iter()
            .all(|value| value.is_finite())
            && self.min_lat <= self.max_lat
            && self.min_lon <= self.max_lon
    }
}

pub const WORLD: Bounds = Bounds {
    min_lat: -90.0,
    max_lat: 90.0,
    min_lon: -180.0,
    max_lon: 180.0,
};

pub const MAX_COLUMNS: usize = 24;
pub const DEFAULT_COLUMNS: usize = 8;

struct Cell {
    count: usize,
    lat_sum: f64,
    lon_sum: f64,
    bounds: Bounds,
}

/// Pins for the points inside "view", on a grid of "columns" cells across the view.
pub fn clusters(points: &[Point], view: Bounds, columns: usize) -> Value {
    let columns = columns.clamp(1, MAX_COLUMNS);
    let view = if view.valid() { view } else { WORLD };
    let lat_cell = ((view.max_lat - view.min_lat) / columns as f64).max(1e-8);
    let lon_cell = ((view.max_lon - view.min_lon) / columns as f64).max(1e-8);
    let mut cells: HashMap<(i64, i64), Cell> = HashMap::new();
    let mut in_view = 0usize;
    for point in points.iter().filter(|point| view.contains(point)) {
        in_view += 1;
        let row = (point.latitude / lat_cell).floor() as i64;
        let col = (point.longitude / lon_cell).floor() as i64;
        let cell = cells.entry((row, col)).or_insert(Cell {
            count: 0,
            lat_sum: 0.0,
            lon_sum: 0.0,
            bounds: Bounds {
                min_lat: point.latitude,
                max_lat: point.latitude,
                min_lon: point.longitude,
                max_lon: point.longitude,
            },
        });
        cell.count += 1;
        cell.lat_sum += point.latitude;
        cell.lon_sum += point.longitude;
        cell.bounds.min_lat = cell.bounds.min_lat.min(point.latitude);
        cell.bounds.max_lat = cell.bounds.max_lat.max(point.latitude);
        cell.bounds.min_lon = cell.bounds.min_lon.min(point.longitude);
        cell.bounds.max_lon = cell.bounds.max_lon.max(point.longitude);
    }
    let mut rows: Vec<((i64, i64), Cell)> = cells.into_iter().collect();
    rows.sort_by_key(|(key, _)| *key);
    let pins: Vec<Value> = rows
        .into_iter()
        .map(|((row, col), cell)| {
            json!({
                "id": format!("{row}:{col}"),
                "latitude": cell.lat_sum / cell.count as f64,
                "longitude": cell.lon_sum / cell.count as f64,
                "count": cell.count,
                "min_lat": cell.bounds.min_lat,
                "max_lat": cell.bounds.max_lat,
                "min_lon": cell.bounds.min_lon,
                "max_lon": cell.bounds.max_lon,
            })
        })
        .collect();
    json!({
        "total": points.len(),
        "in_view": in_view,
        "clusters": pins,
    })
}

/// Photo ids inside "view", at most "limit" of them.
pub fn photo_ids(points: &[Point], view: Bounds, limit: usize) -> Value {
    let view = if view.valid() { view } else { WORLD };
    let mut ids: Vec<&str> = Vec::new();
    let mut count = 0usize;
    for point in points.iter().filter(|point| view.contains(point)) {
        count += 1;
        if ids.len() < limit {
            ids.push(point.path.as_str());
        }
    }
    json!({
        "count": count,
        "truncated": count > ids.len(),
        "ids": ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(path: &str, latitude: f64, longitude: f64) -> Point {
        Point {
            path: path.to_string(),
            latitude,
            longitude,
        }
    }

    #[test]
    fn a_wide_view_makes_few_pins_and_counts_every_photo_once() {
        let mut points = Vec::new();
        for index in 0..2000 {
            points.push(point(
                &format!("a/{index}.jpg"),
                37.0 + (index % 40) as f64 * 0.001,
                -122.0 + (index % 37) as f64 * 0.001,
            ));
        }
        for index in 0..500 {
            points.push(point(&format!("b/{index}.jpg"), 48.85, 2.35));
        }
        let view = clusters(&points, WORLD, 8);
        let pins = view["clusters"].as_array().unwrap();
        assert_eq!(pins.len(), 2);
        let total: u64 = pins.iter().map(|pin| pin["count"].as_u64().unwrap()).sum();
        assert_eq!(total, 2500);
        assert_eq!(view["in_view"], 2500);
        assert_eq!(view["total"], 2500);
    }

    #[test]
    fn a_tight_view_only_counts_what_is_inside_it() {
        let points = vec![point("in.jpg", 10.0, 10.0), point("out.jpg", 40.0, 40.0)];
        let view = Bounds {
            min_lat: 9.0,
            max_lat: 11.0,
            min_lon: 9.0,
            max_lon: 11.0,
        };
        let result = clusters(&points, view, 8);
        assert_eq!(result["in_view"], 1);
        assert_eq!(result["total"], 2);
        assert_eq!(result["clusters"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_pin_opens_to_exactly_its_own_photos() {
        let points = vec![
            point("a.jpg", 10.0, 10.0),
            point("b.jpg", 10.001, 10.001),
            point("c.jpg", 60.0, 100.0),
        ];
        let result = clusters(&points, WORLD, 8);
        let pin = result["clusters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|pin| pin["count"] == 2)
            .unwrap();
        let view = Bounds {
            min_lat: pin["min_lat"].as_f64().unwrap(),
            max_lat: pin["max_lat"].as_f64().unwrap(),
            min_lon: pin["min_lon"].as_f64().unwrap(),
            max_lon: pin["max_lon"].as_f64().unwrap(),
        };
        let ids = photo_ids(&points, view, 100);
        assert_eq!(ids["count"], 2);
        assert_eq!(ids["ids"], json!(["a.jpg", "b.jpg"]));
        assert_eq!(ids["truncated"], false);
        let capped = photo_ids(&points, WORLD, 1);
        assert_eq!(capped["count"], 3);
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["ids"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_bad_view_falls_back_to_the_world_and_columns_are_capped() {
        let points = vec![point("a.jpg", 1.0, 1.0)];
        let bad = Bounds {
            min_lat: f64::NAN,
            max_lat: 1.0,
            min_lon: 0.0,
            max_lon: 1.0,
        };
        assert_eq!(clusters(&points, bad, 0)["in_view"], 1);
        assert_eq!(clusters(&points, WORLD, 10_000)["in_view"], 1);
    }

    #[test]
    fn three_hundred_fifty_thousand_points_make_pins_quickly() {
        let mut points = Vec::with_capacity(350_000);
        for index in 0..350_000u32 {
            points.push(point(
                &format!("2026/{index}.jpg"),
                -60.0 + (index % 1200) as f64 * 0.1,
                -170.0 + (index % 3400) as f64 * 0.1,
            ));
        }
        let started = std::time::Instant::now();
        let result = clusters(&points, WORLD, 8);
        let took = started.elapsed();
        assert!(result["clusters"].as_array().unwrap().len() <= 64);
        assert!(took.as_secs_f64() < 1.5, "{took:?}");
    }
}
