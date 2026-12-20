//! Relief, lakes and place names of a region, from the outputs of `flying_corpus`
//! (`copernicus_dem` tiles and `osm` layers).

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use tiff::decoder::{Decoder, DecodingResult, Limits};

use crate::frame::Frame;

/// One Copernicus tile: a degree square, row 0 at the north, pixels are areas.
struct Tile {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

fn read_tile(path: &Path) -> Result<Tile> {
    let file = BufReader::new(File::open(path)?);
    let mut dec = Decoder::new(file)?.with_limits(Limits::unlimited());
    let (w, h) = dec.dimensions()?;
    let data = match dec.read_image()? {
        DecodingResult::F32(v) => v,
        DecodingResult::I16(v) => v.into_iter().map(|x| x as f32).collect(),
        _ => bail!("{}: unexpected sample type", path.display()),
    };
    Ok(Tile {
        w: w as usize,
        h: h as usize,
        data,
    })
}

/// Elevation model read from `Copernicus_DSM_COG_10_<N|S>yy_00_<E|W>xxx_00_DEM.tif` tiles.
pub struct Dem {
    tiles: HashMap<(i32, i32), Tile>,
}

impl Dem {
    /// Loads the tiles covering `[west, south, east, north]`; missing tiles read as sea level.
    pub fn load(dir: &Path, bbox: [f64; 4]) -> Result<Dem> {
        let mut tiles = HashMap::new();
        for lat in (bbox[1].floor() as i32 - 1)..=(bbox[3].floor() as i32 + 1) {
            for lon in (bbox[0].floor() as i32 - 1)..=(bbox[2].floor() as i32 + 1) {
                let name = format!(
                    "Copernicus_DSM_COG_10_{}{:02}_00_{}{:03}_00_DEM.tif",
                    if lat < 0 { 'S' } else { 'N' },
                    lat.abs(),
                    if lon < 0 { 'W' } else { 'E' },
                    lon.abs()
                );
                let path = dir.join(name);
                if path.exists() {
                    tiles.insert(
                        (lat, lon),
                        read_tile(&path).with_context(|| path.display().to_string())?,
                    );
                }
            }
        }
        Ok(Dem { tiles })
    }

    pub fn tiles(&self) -> usize {
        self.tiles.len()
    }

    fn pixel(&self, lat: i32, lon: i32, row: i64, col: i64) -> Option<f32> {
        let t = self.tiles.get(&(lat, lon))?;
        // step over the edge of the tile into its neighbour
        if row < 0 {
            return self.pixel(lat + 1, lon, row + t.h as i64, col);
        }
        if row >= t.h as i64 {
            return self.pixel(lat - 1, lon, row - t.h as i64, col);
        }
        if col < 0 {
            let n = self.tiles.get(&(lat, lon - 1))?;
            return self.pixel(lat, lon - 1, row, col + n.w as i64);
        }
        if col >= t.w as i64 {
            return self.pixel(lat, lon + 1, row, col - t.w as i64);
        }
        Some(t.data[row as usize * t.w + col as usize])
    }

    /// Bilinear elevation, m; 0 where there is no data.
    pub fn elevation(&self, lat: f64, lon: f64) -> f32 {
        let (tlat, tlon) = (lat.floor() as i32, lon.floor() as i32);
        let Some(t) = self.tiles.get(&(tlat, tlon)) else {
            return 0.0;
        };
        let fr = (tlat as f64 + 1.0 - lat) * t.h as f64 - 0.5;
        let fc = (lon - tlon as f64) * t.w as f64 - 0.5;
        let (r0, c0) = (fr.floor(), fc.floor());
        let (wr, wc) = ((fr - r0) as f32, (fc - c0) as f32);
        let p = |dr: i64, dc: i64| {
            let (r, c) = (r0 as i64 + dr, c0 as i64 + dc);
            self.pixel(tlat, tlon, r, c)
                .or_else(|| {
                    self.pixel(
                        tlat,
                        tlon,
                        r.clamp(0, t.h as i64 - 1),
                        c.clamp(0, t.w as i64 - 1),
                    )
                })
                .unwrap_or(0.0)
        };
        let top = p(0, 0) * (1.0 - wc) + p(0, 1) * wc;
        let bottom = p(1, 0) * (1.0 - wc) + p(1, 1) * wc;
        top * (1.0 - wr) + bottom * wr
    }
}

/// Raster over the frame: `w * h` nodes, row 0 at the south, node `(c, r)` at
/// `(-hw + c * cell, -hh + r * cell)`.
pub struct Raster {
    pub w: usize,
    pub h: usize,
    pub cell: f64,
}

impl Raster {
    pub fn new(frame: &Frame, cell: f64) -> Raster {
        Raster {
            w: (2.0 * frame.hw / cell).floor() as usize + 1,
            h: (2.0 * frame.hh / cell).floor() as usize + 1,
            cell,
        }
    }
}

/// `terrain.bin`: elevation of every node as `i16`, m.
pub fn heights(dem: &Dem, frame: &Frame, raster: &Raster) -> Vec<i16> {
    use rayon::prelude::*;
    (0..raster.w * raster.h)
        .into_par_iter()
        .map(|i| {
            let (c, r) = (i % raster.w, i / raster.w);
            let (lat, lon) = frame.proj.inverse(
                -frame.hw + c as f64 * raster.cell,
                -frame.hh + r as f64 * raster.cell,
            );
            dem.elevation(lat, lon).round().clamp(-500.0, 9000.0) as i16
        })
        .collect()
}

fn features(path: &Path) -> Result<Vec<serde_json::Value>> {
    let v: serde_json::Value = serde_json::from_reader(BufReader::new(File::open(path)?))?;
    Ok(v["features"].as_array().cloned().unwrap_or_default())
}

fn rings(geometry: &serde_json::Value) -> Vec<Vec<[f64; 2]>> {
    let ring = |r: &serde_json::Value| -> Vec<[f64; 2]> {
        r.as_array()
            .map(|pts| {
                pts.iter()
                    .filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?]))
                    .collect()
            })
            .unwrap_or_default()
    };
    let polygon = |p: &serde_json::Value| -> Vec<Vec<[f64; 2]>> {
        p.as_array()
            .map(|rs| rs.iter().map(ring).collect())
            .unwrap_or_default()
    };
    match geometry["type"].as_str() {
        Some("Polygon") => polygon(&geometry["coordinates"]),
        Some("MultiPolygon") => geometry["coordinates"]
            .as_array()
            .map(|ps| ps.iter().flat_map(polygon).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `water.bin`: one byte per node of the raster, 255 inside a lake (even-odd fill of the rings of
/// the polygons of `lakes.geojson`).
pub fn water(path: &Path, frame: &Frame, raster: &Raster) -> Result<Vec<u8>> {
    let mut mask = vec![0u8; raster.w * raster.h];
    for f in features(path)? {
        let rings: Vec<Vec<[f64; 2]>> = rings(&f["geometry"])
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|[lon, lat]| {
                        let (x, y) = frame.proj.forward(lat, lon);
                        [(x + frame.hw) / raster.cell, (y + frame.hh) / raster.cell]
                    })
                    .collect()
            })
            .collect();
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for p in rings.iter().flatten() {
            lo = lo.min(p[1]);
            hi = hi.max(p[1]);
        }
        if lo > hi {
            continue;
        }
        let (r0, r1) = (
            lo.ceil().max(0.0) as usize,
            (hi.floor().min(raster.h as f64 - 1.0)).max(-1.0) as i64,
        );
        for r in r0 as i64..=r1 {
            let y = r as f64;
            let mut xs: Vec<f64> = Vec::new();
            for ring in &rings {
                for i in 0..ring.len() {
                    let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
                    if (a[1] <= y) != (b[1] <= y) {
                        xs.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                    }
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks(2).filter(|p| p.len() == 2) {
                let (c0, c1) = (
                    pair[0].ceil().max(0.0) as i64,
                    pair[1].floor().min(raster.w as f64 - 1.0) as i64,
                );
                for c in c0..=c1 {
                    mask[r as usize * raster.w + c as usize] = 255;
                }
            }
        }
    }
    Ok(mask)
}

#[derive(Serialize)]
pub struct Label {
    pub name: String,
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// Names shown in the scene: the towns and cities of `places.geojson` and the `peaks` highest
/// summits of `peaks.geojson`, no two of them closer than `spacing` metres.
pub fn labels(
    dir: &Path,
    dem: &Dem,
    frame: &Frame,
    peaks: usize,
    spacing: f64,
) -> Result<Vec<Label>> {
    let read = |file: &str, keep: &dyn Fn(&str) -> bool| -> Result<Vec<Label>> {
        let path = dir.join(file);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for f in features(&path)? {
            let p = &f["properties"];
            let (Some(name), Some(kind)) = (p["name"].as_str(), p["kind"].as_str()) else {
                continue;
            };
            let c = &f["geometry"]["coordinates"];
            let (Some(lon), Some(lat)) = (c[0].as_f64(), c[1].as_f64()) else {
                continue;
            };
            let (x, y) = frame.proj.forward(lat, lon);
            let z = dem.elevation(lat, lon) as f64;
            if keep(kind) && frame.contains([x, y, z.max(0.0)]) {
                out.push(Label {
                    name: name.to_string(),
                    kind: kind.to_string(),
                    x: x.round(),
                    y: y.round(),
                    z: z.round(),
                });
            }
        }
        Ok(out)
    };
    let mut out = read("places.geojson", &|k| k == "city")?;
    out.extend(read("places.geojson", &|k| k == "town")?);
    let mut summits = read("peaks.geojson", &|k| k == "peak")?;
    summits.sort_by(|a, b| b.z.total_cmp(&a.z));
    let towns = out.len();
    for s in summits {
        if out.len() >= towns + peaks {
            break;
        }
        if out.iter().all(|o| (o.x - s.x).hypot(o.y - s.y) >= spacing) {
            out.push(s);
        }
    }
    Ok(out)
}
