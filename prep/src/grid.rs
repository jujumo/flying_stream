//! Density of the flights on a grid of voxels.

use crate::frame::Grid;
use crate::legs::RawLeg;

/// Time between two samples of a leg, s.
const SAMPLE: f64 = 4.0;

/// The voxels one flight goes through, each once. A spiral counts where its centre is.
pub fn flight_voxels(legs: &[RawLeg], grid: &Grid) -> Vec<u32> {
    let mut voxels = Vec::new();
    for g in legs {
        let n = (g.dt / SAMPLE).ceil().max(1.0) as usize;
        let d = [g.b[0] - g.a[0], g.b[1] - g.a[1], g.b[2] - g.a[2]];
        for k in 0..n {
            let u = (k as f64 + 0.5) / n as f64;
            if let Some(v) = grid.voxel([g.a[0] + u * d[0], g.a[1] + u * d[1], g.a[2] + u * d[2]]) {
                voxels.push(v);
            }
        }
    }
    voxels.sort_unstable();
    voxels.dedup();
    voxels
}

/// `density.bin`: one byte per voxel, `round(16 * log2(1 + flights))`.
pub fn density_bytes(density: &[u32]) -> Vec<u8> {
    density
        .iter()
        .map(|&n| (16.0 * (1.0 + n as f64).log2()).round().clamp(0.0, 255.0) as u8)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Frame, RegionDef};

    #[test]
    fn a_flight_counts_once_per_voxel() {
        let frame = Frame::new(&RegionDef {
            title: None,
            bbox: [5.3, 44.8, 7.2, 46.4],
            zmax: None,
        });
        let grid = Grid::new(&frame, 500.0, 200.0);
        let leg = |a: [f64; 3], b: [f64; 3]| RawLeg {
            a,
            b,
            ta: 0.0,
            dt: 40.0,
            turns: 0.0,
            radius: 0.0,
            theta: 0.0,
        };
        let there = leg([10.0, 10.0, 1110.0], [410.0, 10.0, 1070.0]);
        let back = leg([410.0, 10.0, 1070.0], [10.0, 20.0, 1110.0]);
        let v = grid.voxel([10.0, 10.0, 1110.0]).unwrap();
        assert_eq!(flight_voxels(&[there, back], &grid), vec![v]);
        let far = leg([10.0, 10.0, 1110.0], [1510.0, 10.0, 1110.0]);
        assert_eq!(flight_voxels(&[far], &grid), vec![v, v + 1, v + 2]);
        assert_eq!(density_bytes(&[0, 1, 3, 1_000_000]), vec![0, 16, 32, 255]);
    }
}
