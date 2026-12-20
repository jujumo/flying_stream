//! Density and flow of the flights on a grid of voxels.
//!
//! The flow keeps the traffic of a voxel apart in `SECTORS` classes: eight headings and the
//! thermals, so that two streams crossing in a voxel do not average to nothing.

use std::collections::HashMap;
use std::f64::consts::PI;

use crate::frame::Grid;
use crate::legs::RawLeg;

pub const HEADINGS: usize = 8;
/// Class of the spirals: velocity of the centre (drift and climb).
pub const THERMAL: usize = 8;
pub const SECTORS: usize = 9;
/// Time between two samples of a leg, s.
const SAMPLE: f64 = 4.0;
/// Velocity units in `flow.bin`, m/s.
pub const V_UNIT: f64 = 0.25;
pub const VZ_UNIT: f64 = 0.05;

/// Class of a leg: heading sector `k` is centred on `k * 45°` from east, counter-clockwise.
pub fn sector(leg: &RawLeg) -> usize {
    if leg.is_spiral() {
        return THERMAL;
    }
    let a = (leg.b[1] - leg.a[1]).atan2(leg.b[0] - leg.a[0]);
    (a / (2.0 * PI / HEADINGS as f64))
        .round()
        .rem_euclid(HEADINGS as f64) as usize
}

/// Sums over the time spent in a (voxel, sector): velocity times seconds, seconds, flights.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cell {
    pub v: [f64; 3],
    pub seconds: f64,
    pub flights: u32,
}

#[derive(Default)]
pub struct Accumulator {
    /// Flights through each voxel.
    pub density: Vec<u32>,
    /// Key: `voxel * SECTORS + sector`.
    pub flow: HashMap<u64, Cell>,
}

/// What one flight adds to the accumulator.
#[derive(Default)]
pub struct FlightCells {
    voxels: Vec<u32>,
    flow: Vec<(u64, Cell)>,
}

pub fn flight_cells(legs: &[RawLeg], grid: &Grid) -> FlightCells {
    let mut voxels = Vec::new();
    let mut flow: HashMap<u64, Cell> = HashMap::new();
    for g in legs {
        let n = (g.dt / SAMPLE).ceil().max(1.0) as usize;
        let w = g.dt / n as f64;
        let d = [g.b[0] - g.a[0], g.b[1] - g.a[1], g.b[2] - g.a[2]];
        let s = sector(g);
        for k in 0..n {
            let u = (k as f64 + 0.5) / n as f64;
            let Some(v) = grid.voxel([g.a[0] + u * d[0], g.a[1] + u * d[1], g.a[2] + u * d[2]])
            else {
                continue;
            };
            voxels.push(v);
            let c = flow
                .entry(v as u64 * SECTORS as u64 + s as u64)
                .or_default();
            for (sum, delta) in c.v.iter_mut().zip(d) {
                *sum += delta / g.dt * w;
            }
            c.seconds += w;
            c.flights = 1;
        }
    }
    voxels.sort_unstable();
    voxels.dedup();
    FlightCells {
        voxels,
        flow: flow.into_iter().collect(),
    }
}

impl Accumulator {
    pub fn new(grid: &Grid) -> Accumulator {
        Accumulator {
            density: vec![0; grid.len()],
            flow: HashMap::new(),
        }
    }

    pub fn add(&mut self, cells: &FlightCells) {
        for &v in &cells.voxels {
            self.density[v as usize] += 1;
        }
        for (key, c) in &cells.flow {
            let e = self.flow.entry(*key).or_default();
            for i in 0..3 {
                e.v[i] += c.v[i];
            }
            e.seconds += c.seconds;
            e.flights += c.flights;
        }
    }

    /// `density.bin`: one byte per voxel, `round(16 * log2(1 + flights))`.
    pub fn density_bytes(&self) -> Vec<u8> {
        self.density
            .iter()
            .map(|&n| log_code(n as f64, 16.0))
            .collect()
    }

    /// `flow.bin`, for the entries seen in at least `min_flights` flights, sorted by voxel then sector:
    /// `start` (`u32` per voxel, plus one: first entry of the voxel), then 4 bytes per entry
    /// (sector `u8`, `vx`, `vy` in `V_UNIT` and `vz` in `VZ_UNIT` as `i8`), then one byte per entry
    /// (`round(12 * log2(1 + minutes))`). Returns the bytes and the number of entries.
    pub fn flow_bytes(&self, min_flights: u32) -> (Vec<u8>, usize) {
        let mut keys: Vec<u64> = self
            .flow
            .iter()
            .filter(|(_, c)| c.flights >= min_flights && c.seconds > 0.0)
            .map(|(k, _)| *k)
            .collect();
        keys.sort_unstable();
        let nv = self.density.len();
        let mut start = vec![0u32; nv + 1];
        for k in &keys {
            start[(k / SECTORS as u64) as usize + 1] += 1;
        }
        for v in 0..nv {
            start[v + 1] += start[v];
        }
        let mut out = Vec::with_capacity(4 * (nv + 1) + 5 * keys.len());
        for s in &start {
            out.extend_from_slice(&s.to_le_bytes());
        }
        let q = |v: f64, unit: f64| (v / unit).round().clamp(-127.0, 127.0) as i8 as u8;
        for k in &keys {
            let c = &self.flow[k];
            let v = [c.v[0] / c.seconds, c.v[1] / c.seconds, c.v[2] / c.seconds];
            out.extend_from_slice(&[
                (k % SECTORS as u64) as u8,
                q(v[0], V_UNIT),
                q(v[1], V_UNIT),
                q(v[2], VZ_UNIT),
            ]);
        }
        for k in &keys {
            out.push(log_code(self.flow[k].seconds / 60.0, 12.0));
        }
        (out, keys.len())
    }
}

fn log_code(v: f64, scale: f64) -> u8 {
    (scale * (1.0 + v).log2()).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Frame, RegionDef};

    fn leg(a: [f64; 3], b: [f64; 3], dt: f64, turns: f64) -> RawLeg {
        RawLeg {
            a,
            b,
            ta: 0.0,
            dt,
            turns,
            radius: 20.0,
            theta: 0.0,
        }
    }

    #[test]
    fn sectors() {
        let o = [0.0, 0.0, 1000.0];
        assert_eq!(sector(&leg(o, [100.0, 0.0, 1000.0], 10.0, 0.0)), 0);
        assert_eq!(sector(&leg(o, [0.0, 100.0, 1000.0], 10.0, 0.0)), 2);
        assert_eq!(sector(&leg(o, [-100.0, -1.0, 1000.0], 10.0, 0.0)), 4);
        assert_eq!(sector(&leg(o, [70.0, -70.0, 1000.0], 10.0, 0.0)), 7);
        assert_eq!(sector(&leg(o, [100.0, 0.0, 1000.0], 10.0, 4.0)), THERMAL);
    }

    #[test]
    fn flow_of_two_opposite_flights() {
        let frame = Frame::new(&RegionDef {
            title: None,
            bbox: [5.3, 44.8, 7.2, 46.4],
            zmax: None,
        });
        let grid = Grid::new(&frame, 500.0, 200.0);
        let east = leg([10.0, 10.0, 1110.0], [410.0, 10.0, 1070.0], 40.0, 0.0);
        let west = leg([410.0, 20.0, 1110.0], [10.0, 20.0, 1070.0], 40.0, 0.0);
        let mut acc = Accumulator::new(&grid);
        for g in [east, west, east] {
            acc.add(&flight_cells(&[g], &grid));
        }
        let v = grid.voxel([10.0, 10.0, 1110.0]).unwrap() as usize;
        assert_eq!(acc.density[v], 3);
        assert_eq!(acc.density.iter().sum::<u32>(), 3);
        let (bytes, n) = acc.flow_bytes(2);
        assert_eq!(n, 1); // the westward stream has a single flight
        let at = 4 * (grid.len() + 1);
        assert_eq!(
            u32::from_le_bytes(bytes[4 * (v + 1)..4 * (v + 2)].try_into().unwrap()),
            1
        );
        assert_eq!(&bytes[at..at + 4], &[0, 40, 0, (-20i8) as u8]);
        let (_, n) = acc.flow_bytes(1);
        assert_eq!(n, 2);
        assert_eq!(acc.density_bytes()[v], 32);
    }
}
