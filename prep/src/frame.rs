//! The frame of a region: a stereographic plane tangent at the centre of its bounding box, in
//! metres (x east, y north), and the altitude in metres. The viewer uses the same frame.

use serde::Deserialize;
use volight_core::geo::Projection;

#[derive(Clone, Debug, Deserialize)]
pub struct RegionDef {
    pub title: Option<String>,
    /// West, south, east, north, in degrees.
    pub bbox: [f64; 4],
    /// Top of the scene, m.
    pub zmax: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub proj: Projection,
    pub lat0: f64,
    pub lon0: f64,
    /// Half extents of the scene, m: x in [-hw, hw], y in [-hh, hh], z in [0, zmax].
    pub hw: f64,
    pub hh: f64,
    pub zmax: f64,
}

impl Frame {
    pub fn new(def: &RegionDef) -> Frame {
        let [west, south, east, north] = def.bbox;
        let (lat0, lon0) = ((south + north) / 2.0, (west + east) / 2.0);
        let proj = Projection::new(lat0, lon0);
        let hw = proj.forward(lat0, east).0;
        let hh = proj.forward(north, lon0).1;
        Frame {
            proj,
            lat0,
            lon0,
            hw: hw.floor(),
            hh: hh.floor(),
            zmax: def.zmax.unwrap_or(5000.0),
        }
    }

    pub fn contains(&self, p: [f64; 3]) -> bool {
        p[0].abs() <= self.hw && p[1].abs() <= self.hh && p[2] >= 0.0 && p[2] <= self.zmax
    }
}

/// Regular grid of voxels over a frame; voxel index = `(iz * ny + iy) * nx + ix`.
#[derive(Clone, Debug)]
pub struct Grid {
    pub cell: f64,
    pub cell_z: f64,
    pub nx: usize,
    pub ny: usize,
    pub nz: usize,
    hw: f64,
    hh: f64,
}

impl Grid {
    pub fn new(frame: &Frame, cell: f64, cell_z: f64) -> Grid {
        Grid {
            cell,
            cell_z,
            nx: (2.0 * frame.hw / cell).ceil() as usize,
            ny: (2.0 * frame.hh / cell).ceil() as usize,
            nz: (frame.zmax / cell_z).ceil() as usize,
            hw: frame.hw,
            hh: frame.hh,
        }
    }

    pub fn len(&self) -> usize {
        self.nx * self.ny * self.nz
    }

    pub fn voxel(&self, p: [f64; 3]) -> Option<u32> {
        let ix = ((p[0] + self.hw) / self.cell).floor();
        let iy = ((p[1] + self.hh) / self.cell).floor();
        let iz = (p[2] / self.cell_z).floor();
        if ix < 0.0 || iy < 0.0 || iz < 0.0 {
            return None;
        }
        let (ix, iy, iz) = (ix as usize, iy as usize, iz as usize);
        if ix >= self.nx || iy >= self.ny || iz >= self.nz {
            return None;
        }
        Some(((iz * self.ny + iy) * self.nx + ix) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame::new(&RegionDef {
            title: None,
            bbox: [5.3, 44.8, 7.2, 46.4],
            zmax: None,
        })
    }

    #[test]
    fn frame_is_centred() {
        let f = frame();
        assert!((f.hw - 74_600.0).abs() < 1000.0, "{}", f.hw);
        assert!((f.hh - 88_900.0).abs() < 1000.0, "{}", f.hh);
        assert!(f.contains([0.0, 0.0, 1000.0]));
        assert!(!f.contains([f.hw + 1.0, 0.0, 1000.0]));
        assert!(!f.contains([0.0, 0.0, -1.0]));
    }

    #[test]
    fn voxel_index() {
        let f = frame();
        let g = Grid::new(&f, 500.0, 200.0);
        assert_eq!(g.voxel([-f.hw, -f.hh, 0.0]), Some(0));
        assert_eq!(g.voxel([-f.hw + 500.0, -f.hh, 0.0]), Some(1));
        assert_eq!(g.voxel([-f.hw, -f.hh + 500.0, 0.0]), Some(g.nx as u32));
        assert_eq!(g.voxel([-f.hw, -f.hh, 200.0]), Some((g.nx * g.ny) as u32));
        assert_eq!(g.voxel([f.hw + 600.0, 0.0, 0.0]), None);
        assert_eq!(g.voxel([0.0, 0.0, 1e6]), None);
    }
}
