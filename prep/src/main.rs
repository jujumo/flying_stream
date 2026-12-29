//! Prepares the data of the flying_stream viewer for one region: the legs of the Volight flights
//! crossing it (and, to compare, the original fixes of a sample of them, read from IGCZ files), their density on a grid of voxels, the relief, the lakes and the names.
//! The files are described in the README.

mod exemplars;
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
    /// The density always uses every flight.
    #[arg(long, default_value_t = 8000)]
    max_flights: usize,
    /// Corpus of IGCZ files of the same flights: `<dir>/<year>/<id>.igcz`, laid out as the Volight
    /// corpus. When given, a sample of the flights is also written from their original fixes, to
    /// compare both sources in the viewer.
    #[arg(long)]
    igcz: Option<PathBuf>,
    /// Number of flights of the comparison (random sample of the flights kept, 0: all).
    #[arg(long, default_value_t = 1000)]
    igc_flights: usize,
    /// Shortest step between two fixes kept from an IGC track, s.
    #[arg(long, default_value_t = 1.0)]
    igc_step: f64,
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
    /// Also write exemplars: real stretches of flights chosen by coverage among every flight of the
    /// region, with a weight, at each of these bin sizes (m, horizontal), e.g. `500,2000`.
    #[arg(long, value_delimiter = ',')]
    exemplars: Vec<f64>,
    /// Largest number of flights selected in one bin of the exemplars.
    #[arg(long, default_value_t = 32)]
    exemplar_quota: u32,
    /// Shortest run of exemplar legs, s (shorter ones are extended along their flight).
    #[arg(long, default_value_t = 240.0)]
    exemplar_run: f64,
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
    /// Lists of legs the viewer can show; the first one is `legs.bin`, described above.
    sources: Vec<Source>,
    grid: GridMeta,
    terrain: Option<TerrainMeta>,
    labels: usize,
}

#[derive(Serialize)]
struct Source {
    id: String,
    title: String,
    file: String,
    flights: usize,
    legs: usize,
    /// The `radius` byte of the legs is a weight: the flights a leg stands for.
    weighted: bool,
}

#[derive(Serialize)]
struct GridMeta {
    cell: f64,
    cell_z: f64,
    nx: usize,
    ny: usize,
    nz: usize,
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

/// Legs and voxels of one file; `None` when it does not decode or does not cross the region.
fn one_flight(
    path: &Path,
    frame: &Frame,
    grid: &Grid,
    bbox: [f64; 4],
) -> Option<(Vec<Leg>, Vec<u32>)> {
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
    Some((out, grid::flight_voxels(&raw, grid)))
}

/// Legs of one flight from both sources, for the comparison: Volight, then the fixes of the IGC
/// file over the same moments. `None` when the IGCZ file is missing or does not decode.
fn both_sources(vlt: &Path, igcz: &Path, frame: &Frame, step: f64) -> Option<(Vec<Leg>, Vec<Leg>)> {
    let flight = volight_core::decode_flight(&fs::read(vlt).ok()?).ok()?;
    let raw = legs::flight_legs(&flight, frame);
    let track = volight_core::igc::parse_igc(&igcz::decode(&fs::read(igcz).ok()?).ok()?);
    let fixes = legs::igc_legs(&track, frame, flight.t0 as f64, &legs::spans(&raw), step);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    legs::quantise(&raw, flight.t0 as f64, frame.lon0, &mut a);
    legs::quantise(&fixes, flight.t0 as f64, frame.lon0, &mut b);
    Some((a, b))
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

    let mut density = vec![0u32; grid.len()];
    let mut flights: Vec<(&Path, Vec<Leg>)> = Vec::new();
    for chunk in files.chunks(8192) {
        let done: Vec<_> = chunk
            .par_iter()
            .filter_map(|p| Some((p.as_path(), one_flight(p, &frame, &grid, def.bbox)?)))
            .collect();
        for (path, (legs, voxels)) in done {
            for v in voxels {
                density[v as usize] += 1;
            }
            flights.push((path, legs));
        }
    }
    let in_region = flights.len();
    let kept = sample(in_region, args.max_flights, args.seed);
    let legs: Vec<Leg> = kept
        .iter()
        .flat_map(|&i| flights[i].1.iter().copied())
        .collect();
    eprintln!(
        "{in_region} flights cross the region, {} kept, {} legs ({:.1} s)",
        kept.len(),
        legs.len(),
        t.elapsed().as_secs_f64()
    );

    write(&dir, "legs.bin", &legs::to_bytes(&legs))?;
    write(&dir, "density.bin", &grid::density_bytes(&density))?;
    let mut sources = vec![Source {
        id: "volight".into(),
        title: "Volight".into(),
        file: "legs.bin".into(),
        flights: kept.len(),
        legs: legs.len(),
        weighted: false,
    }];
    drop(legs);

    let mut cells: Vec<f64> = args.exemplars.iter().map(|c| c.round()).collect();
    if cells.iter().any(|c| !c.is_finite() || *c < 1.0) {
        return Err(anyhow!("--exemplars: the bin sizes are metres, 1 at least"));
    }
    cells.sort_by(|a, b| a.total_cmp(b));
    cells.dedup();
    // exemplars of an earlier run that this one does not write again
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let stale = name.starts_with("legs_ex")
            && name.ends_with(".bin")
            && !cells.iter().any(|c| name == format!("legs_ex{c:.0}.bin"));
        if stale {
            let _ = fs::remove_file(&path);
        }
    }
    if !cells.is_empty() {
        let named: Vec<(String, &[Leg])> = flights
            .iter()
            .map(|(path, legs)| {
                let name = path.strip_prefix(&args.vlt).unwrap_or(path);
                (name.to_string_lossy().into_owned(), legs.as_slice())
            })
            .collect();
        for &cell in &cells {
            let t1 = Instant::now();
            let params = exemplars::Params {
                cell,
                cell_z: args.cell_z * (cell / args.cell).sqrt(),
                quota_cap: args.exemplar_quota,
                close: 60.0,
                min_run: args.exemplar_run,
                smooth: 60.0,
                seed: args.seed,
            };
            let (legs, s) = exemplars::select(&named, &frame, &params);
            eprintln!(
                "exemplars {cell:.0} x {:.0} m: {} bins, {} flights, {} runs (median {:.0} s), {} legs, \
                 {:.1} % of the flight time, weights up to {:.0}, weighted time {:.1} % ({:.1} s)",
                params.cell_z,
                s.bins,
                s.flights,
                s.runs,
                s.run_median,
                legs.len(),
                100.0 * s.seconds / s.seconds_all,
                s.weight_max,
                100.0 * s.seconds_weighted / s.seconds_all,
                t1.elapsed().as_secs_f64()
            );
            let file = format!("legs_ex{cell:.0}.bin");
            write(&dir, &file, &legs::to_bytes(&legs))?;
            sources.push(Source {
                id: format!("ex{cell:.0}"),
                title: format!("Exemplars of every flight, {cell:.0} m bins"),
                file,
                flights: s.flights,
                legs: legs.len(),
                weighted: true,
            });
        }
    }

    if let Some(igcz_dir) = &args.igcz {
        let sub = sample(kept.len(), args.igc_flights, args.seed.wrapping_add(1));
        let done: Vec<_> = sub
            .par_iter()
            .filter_map(|&k| {
                let vlt = flights[kept[k]].0;
                let igcz = igcz_dir
                    .join(vlt.strip_prefix(&args.vlt).ok()?)
                    .with_extension("igcz");
                both_sources(vlt, &igcz, &frame, args.igc_step)
            })
            .collect();
        let n = done.len();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for (x, y) in done {
            a.extend(x);
            b.extend(y);
        }
        let hours = |l: &[Leg]| l.iter().map(|g| g.dt as f64).sum::<f64>() / 3600.0;
        eprintln!(
            "comparison: {n} flights of {} read from {}; Volight {} legs, {:.0} h; IGC {} legs, {:.0} h",
            sub.len(),
            igcz_dir.display(),
            a.len(),
            hours(&a),
            b.len(),
            hours(&b)
        );
        write(&dir, "legs_volight_sample.bin", &legs::to_bytes(&a))?;
        write(&dir, "legs_igc.bin", &legs::to_bytes(&b))?;
        sources.push(Source {
            id: "volight_sample".into(),
            title: "Volight, flights of the IGC sample".into(),
            file: "legs_volight_sample.bin".into(),
            flights: n,
            legs: a.len(),
            weighted: false,
        });
        sources.push(Source {
            id: "igc".into(),
            title: "IGC fixes (from IGCZ)".into(),
            file: "legs_igc.bin".into(),
            flights: n,
            legs: b.len(),
            weighted: false,
        });
    } else {
        for name in ["legs_volight_sample.bin", "legs_igc.bin"] {
            let _ = fs::remove_file(dir.join(name));
        }
    }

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
        flights: sources[0].flights,
        legs: sources[0].legs,
        sources,
        grid: GridMeta {
            cell: grid.cell,
            cell_z: grid.cell_z,
            nx: grid.nx,
            ny: grid.ny,
            nz: grid.nz,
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
