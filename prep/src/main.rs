//! Prepares the data of the flying_stream viewer for one region: the legs of the Volight flights
//! crossing it, their density and flow on a grid of voxels, the relief, the lakes and the names.
//! The files are described in the README.

mod frame;
mod grid;
mod legs;
mod terrain;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use rayon::prelude::*;
use serde::Serialize;

use frame::{Frame, Grid, RegionDef};
use grid::{Accumulator, FlightCells};
use legs::Leg;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// Name of the region, a table of the regions file.
    #[arg(long, default_value = "alpes_nord")]
    region: String,
    /// TOML file of the regions.
    #[arg(long, default_value = "regions.toml")]
    regions: PathBuf,
    /// Corpus of Volight flights: `<dir>/<year>/<id>.vlt` (any depth).
    #[arg(long)]
    vlt: PathBuf,
    /// Copernicus DEM tiles, as written by `flying_corpus fetch copernicus_dem`.
    #[arg(long)]
    dem: Option<PathBuf>,
    /// OSM layers (`lakes.geojson`, `places.geojson`, `peaks.geojson`), as written by
    /// `flying_corpus fetch osm`.
    #[arg(long)]
    osm: Option<PathBuf>,
    /// Output directory; the region is written in `<out>/<region>/`.
    #[arg(long, default_value = "data")]
    out: PathBuf,
    /// Largest number of flights whose legs are given to the viewer (random sample, 0: all).
    /// The density and the flow always use every flight.
    #[arg(long, default_value_t = 8000)]
    max_flights: usize,
    /// Seed of the sample.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Horizontal size of a voxel, m.
    #[arg(long, default_value_t = 500.0)]
    cell: f64,
    /// Height of a voxel, m.
    #[arg(long, default_value_t = 200.0)]
    cell_z: f64,
    /// Step of the relief raster, m.
    #[arg(long, default_value_t = 100.0)]
    terrain_cell: f64,
    /// A (voxel, sector) of the flow is kept when at least this many flights went through it.
    #[arg(long, default_value_t = 2)]
    min_flights: u32,
    /// Number of summits named in the scene.
    #[arg(long, default_value_t = 60)]
    peaks: usize,
}

#[derive(Serialize)]
struct Meta {
    name: String,
    title: String,
    /// West, south, east, north, degrees.
    bbox: [f64; 4],
    /// Origin of the frame, degrees.
    lat0: f64,
    lon0: f64,
    /// Half extents and top of the scene, m.
    hw: f64,
    hh: f64,
    zmax: f64,
    flights_in_region: usize,
    flights: usize,
    legs: usize,
    grid: GridMeta,
    terrain: Option<TerrainMeta>,
    labels: usize,
}

#[derive(Serialize)]
struct GridMeta {
    cell: f64,
    cell_z: f64,
    nx: usize,
    ny: usize,
    nz: usize,
    sectors: usize,
    flow_entries: usize,
    v_unit: f64,
    vz_unit: f64,
}

#[derive(Serialize)]
struct TerrainMeta {
    w: usize,
    h: usize,
    cell: f64,
    water: bool,
}

fn vlt_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let path = entry?.path();
        if path.is_dir() {
            vlt_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "vlt") {
            out.push(path);
        }
    }
    Ok(())
}

/// Legs and grid cells of one file; `None` when it does not decode or does not cross the region.
fn one_flight(
    path: &Path,
    frame: &Frame,
    grid: &Grid,
    bbox: [f64; 4],
) -> Option<(Vec<Leg>, FlightCells)> {
    let flight = volight_core::decode_flight(&fs::read(path).ok()?).ok()?;
    let lat = volight_core::geo::from_igc_units(flight.lat0);
    let lon = volight_core::geo::from_igc_units(flight.lon0);
    // a flight starting more than 3 degrees away does not come here
    if lat < bbox[1] - 3.0 || lat > bbox[3] + 3.0 || lon < bbox[0] - 3.0 || lon > bbox[2] + 3.0 {
        return None;
    }
    let raw = legs::flight_legs(&flight, frame);
    if raw.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len());
    legs::quantise(&raw, flight.t0 as f64, frame.lon0, &mut out);
    Some((out, grid::flight_cells(&raw, grid)))
}

/// Indices of `k` items out of `n`, in increasing order (partial Fisher-Yates, xorshift64*).
fn sample(n: usize, k: usize, seed: u64) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..n).collect();
    if k == 0 || k >= n {
        return idx;
    }
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for i in 0..k {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        let r = (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as usize;
        idx.swap(i, i + r % (n - i));
    }
    idx.truncate(k);
    idx.sort_unstable();
    idx
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = dir.join(name);
    fs::write(&path, bytes).with_context(|| path.display().to_string())?;
    eprintln!("  {name}: {:.1} MB", bytes.len() as f64 / 1e6);
    Ok(())
}

/// `<out>/regions.json`: the names of the prepared regions.
fn write_index(out: &Path) -> Result<()> {
    let mut names = Vec::new();
    for entry in fs::read_dir(out)? {
        let path = entry?.path();
        if path.join("meta.json").exists() {
            names.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    names.sort();
    fs::write(out.join("regions.json"), serde_json::to_vec(&names)?)?;
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    let t = Instant::now();
    let regions: std::collections::BTreeMap<String, RegionDef> = toml::from_str(
        &fs::read_to_string(&args.regions).with_context(|| args.regions.display().to_string())?,
    )?;
    let def = regions.get(&args.region).ok_or_else(|| {
        anyhow!(
            "region {} is not in {}",
            args.region,
            args.regions.display()
        )
    })?;
    let frame = Frame::new(def);
    let grid = Grid::new(&frame, args.cell, args.cell_z);
    let dir = args.out.join(&args.region);
    fs::create_dir_all(&dir)?;

    let mut files = Vec::new();
    vlt_files(&args.vlt, &mut files)?;
    files.sort();
    eprintln!("{}: {} files", args.vlt.display(), files.len());

    let mut acc = Accumulator::new(&grid);
    let mut flights: Vec<Vec<Leg>> = Vec::new();
    for chunk in files.chunks(8192) {
        let done: Vec<_> = chunk
            .par_iter()
            .filter_map(|p| one_flight(p, &frame, &grid, def.bbox))
            .collect();
        for (legs, cells) in done {
            acc.add(&cells);
            flights.push(legs);
        }
    }
    let in_region = flights.len();
    let kept = sample(in_region, args.max_flights, args.seed);
    let legs: Vec<Leg> = kept
        .iter()
        .flat_map(|&i| flights[i].iter().copied())
        .collect();
    eprintln!(
        "{in_region} flights cross the region, {} kept, {} legs ({:.1} s)",
        kept.len(),
        legs.len(),
        t.elapsed().as_secs_f64()
    );

    write(&dir, "legs.bin", &legs::to_bytes(&legs))?;
    write(&dir, "density.bin", &acc.density_bytes())?;
    let (flow, flow_entries) = acc.flow_bytes(args.min_flights);
    write(&dir, "flow.bin", &flow)?;

    let mut terrain = None;
    let mut labels = 0;
    if let Some(dem_dir) = &args.dem {
        let dem = terrain::Dem::load(dem_dir, def.bbox)?;
        if dem.tiles() == 0 {
            eprintln!(
                "no DEM tile for the region in {}: the relief is flat",
                dem_dir.display()
            );
        }
        let raster = terrain::Raster::new(&frame, args.terrain_cell);
        let h = terrain::heights(&dem, &frame, &raster);
        write(
            &dir,
            "terrain.bin",
            &h.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(),
        )?;
        let mut water = false;
        if let Some(osm) = &args.osm {
            let lakes = osm.join("lakes.geojson");
            if lakes.exists() {
                write(&dir, "water.bin", &terrain::water(&lakes, &frame, &raster)?)?;
                water = true;
            }
            let list = terrain::labels(osm, &dem, &frame, args.peaks, 6000.0)?;
            labels = list.len();
            write(&dir, "labels.json", &serde_json::to_vec(&list)?)?;
        }
        terrain = Some(TerrainMeta {
            w: raster.w,
            h: raster.h,
            cell: raster.cell,
            water,
        });
    }

    let meta = Meta {
        name: args.region.clone(),
        title: def.title.clone().unwrap_or_else(|| args.region.clone()),
        bbox: def.bbox,
        lat0: frame.lat0,
        lon0: frame.lon0,
        hw: frame.hw,
        hh: frame.hh,
        zmax: frame.zmax,
        flights_in_region: in_region,
        flights: kept.len(),
        legs: legs.len(),
        grid: GridMeta {
            cell: grid.cell,
            cell_z: grid.cell_z,
            nx: grid.nx,
            ny: grid.ny,
            nz: grid.nz,
            sectors: grid::SECTORS,
            flow_entries,
            v_unit: grid::V_UNIT,
            vz_unit: grid::VZ_UNIT,
        },
        terrain,
        labels,
    };
    write(&dir, "meta.json", &serde_json::to_vec_pretty(&meta)?)?;
    write_index(&args.out)?;
    eprintln!(
        "{} written in {:.1} s",
        dir.display(),
        t.elapsed().as_secs_f64()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_is_sorted_and_reproducible() {
        let a = sample(1000, 50, 7);
        assert_eq!(a.len(), 50);
        assert!(a.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(a, sample(1000, 50, 7));
        assert_ne!(a, sample(1000, 50, 8));
        assert_eq!(sample(10, 0, 1).len(), 10);
        assert_eq!(sample(10, 20, 1).len(), 10);
    }
}
