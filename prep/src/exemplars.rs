//! Exemplars: real stretches of real flights chosen by coverage instead of at random, each with
//! the weight of the flights it stands for.
//!
//! Space is cut in bins `(x, y, z, heading sector, glide or thermal)`. In every bin the flights
//! are counted (`N`) and the `k(N)` ones with the smallest hash are selected, so that every
//! occupied bin keeps at least one flight and a dense one keeps a few. The legs of a flight in its
//! selected bins are kept, joined in runs long enough for a trail, and a kept leg carries
//! `w = T / K`, the flight time of every flight in its bin over the flight time kept there: the
//! kept legs of a bin, weighted, last as long as every flight that went through it.

use std::collections::HashMap;
use std::f64::consts::PI;

use rayon::prelude::*;

use crate::frame::Frame;
use crate::legs::{Leg, FLAG_CHAIN_START};

/// Number of heading sectors; the bins of sector `SECTORS` hold the legs without a heading
/// (thermals, vertical legs).
const SECTORS: u64 = 8;

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Horizontal size and height of a bin, m.
    pub cell: f64,
    pub cell_z: f64,
    /// Largest number of flights selected in one bin.
    pub quota_cap: u32,
    /// A hole shorter than this between two kept stretches of a flight is kept too, s.
    pub close: f64,
    /// A kept run shorter than this is extended along its flight, s.
    pub min_run: f64,
    /// Half width of the window over which the weight is smoothed along a run, s.
    pub smooth: f64,
    pub seed: u64,
}

#[derive(Debug, Default)]
pub struct Stats {
    pub flights: usize,
    pub runs: usize,
    pub bins: usize,
    /// Flight seconds kept, and those of every flight.
    pub seconds: f64,
    pub seconds_all: f64,
    /// Sum of `w * dt` over the kept legs, with the weights as they are stored: close to
    /// `seconds_all` when the weights are right.
    pub seconds_weighted: f64,
    /// Duration of the run that holds the median kept second, s.
    pub run_median: f64,
    pub weight_max: f64,
}

/// Number of flights selected in a bin that `n` flights go through: half the square root of `n`,
/// one at least. A sparse bin keeps one flight, a dense one enough of them not to look like rails.
pub fn quota(n: u32, cap: u32) -> u32 {
    (((n as f64).sqrt() / 2.0).round() as u32).clamp(1, cap.max(1))
}

/// Weight stored in a leg: `round(16 * log2(w))`.
pub fn weight_byte(w: f64) -> u8 {
    (16.0 * w.max(1.0).log2()).round().clamp(0.0, 255.0) as u8
}

/// Hash of a flight (FNV-1a of its name, then splitmix64 with the seed): the same flights are
/// favoured at every level, and whatever the other flights of the corpus.
pub fn flight_hash(name: &str, seed: u64) -> u32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut z = h ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 32) as u32
}

struct Binner {
    cell: f64,
    cell_z: f64,
    hw: f64,
    hh: f64,
}

impl Binner {
    /// The bins a leg goes through (one every half cell along it), appended to `out`.
    fn bins(&self, g: &Leg, out: &mut Vec<u64>) {
        let (dx, dy, dz) = (g.dx as f64, g.dy as f64, g.dz as f64);
        let h = dx.hypot(dy);
        let sector = if g.turns != 0 || h < 1.0 {
            SECTORS
        } else {
            let a = dy.atan2(dx).rem_euclid(2.0 * PI);
            ((a / (2.0 * PI) * SECTORS as f64) as u64).min(SECTORS - 1)
        };
        let n = (h / (self.cell / 2.0))
            .max(dz.abs() / (self.cell_z / 2.0))
            .ceil()
            .max(1.0) as usize;
        let first = out.len();
        for k in 0..n {
            let u = (k as f64 + 0.5) / n as f64;
            let ix = ((g.x as f64 + u * dx + self.hw) / self.cell).floor().max(0.0) as u64;
            let iy = ((g.y as f64 + u * dy + self.hh) / self.cell).floor().max(0.0) as u64;
            let iz = ((g.z as f64 + u * dz) / self.cell_z).floor().max(0.0) as u64;
            let key = (ix & 0xffff) | (iy & 0xffff) << 16 | (iz & 0xff) << 32 | sector << 40;
            if out[first..].last() != Some(&key) {
                out.push(key);
            }
        }
    }

    /// The bins of the legs of a flight (those of `mask`, when given), in increasing order, with
    /// the time the flight spends in each one, s: the duration of a leg is shared between its bins.
    fn flight_bins(&self, legs: &[Leg], mask: Option<&[bool]>) -> Vec<(u64, f32)> {
        let mut all = Vec::new();
        let mut bins = Vec::new();
        for (i, g) in legs.iter().enumerate() {
            if mask.is_some_and(|m| !m[i]) {
                continue;
            }
            bins.clear();
            self.bins(g, &mut bins);
            let dt = g.dt as f32 / bins.len() as f32;
            all.extend(bins.iter().map(|&b| (b, dt)));
        }
        all.sort_unstable_by_key(|v| v.0);
        let mut out: Vec<(u64, f32)> = Vec::new();
        for (b, dt) in all {
            match out.last_mut() {
                Some(last) if last.0 == b => last.1 += dt,
                _ => out.push((b, dt)),
            }
        }
        out
    }
}

/// Keeps the holes shorter than `close` seconds between two kept stretches of one chain.
fn close_holes(legs: &[Leg], keep: &mut [bool], close: f64) {
    let n = legs.len();
    let starts = |i: usize| i == 0 || legs[i].flags & FLAG_CHAIN_START != 0;
    let mut i = 0;
    while i < n {
        if keep[i] {
            i += 1;
            continue;
        }
        let from = i;
        let mut hole = 0.0;
        let mut broken = from == 0 || !keep[from - 1] || starts(from);
        while i < n && !keep[i] {
            broken |= i > from && starts(i);
            hole += legs[i].dt as f64;
            i += 1;
        }
        if !broken && i < n && !starts(i) && hole < close {
            keep[from..i].fill(true);
        }
    }
}

/// Which legs of a flight are kept, given the bins it is selected in (sorted).
fn keep_mask(legs: &[Leg], selected: &[u64], binner: &Binner, p: &Params) -> Vec<bool> {
    let n = legs.len();
    let mut keep = vec![false; n];
    let mut bins = Vec::new();
    for (i, g) in legs.iter().enumerate() {
        bins.clear();
        binner.bins(g, &mut bins);
        keep[i] = bins.iter().any(|b| selected.binary_search(b).is_ok());
    }
    let starts = |i: usize| i == 0 || legs[i].flags & FLAG_CHAIN_START != 0;
    close_holes(legs, &mut keep, p.close);
    // short runs grow along their chain, one leg at a time on each side, as far as it goes
    let mut i = 0;
    while i < n {
        if !keep[i] {
            i += 1;
            continue;
        }
        let (mut a, mut b) = (i, i);
        let mut dur = legs[i].dt as f64;
        // the run as it stands, then its extension
        loop {
            while b + 1 < n && keep[b + 1] && !starts(b + 1) {
                b += 1;
                dur += legs[b].dt as f64;
            }
            while a > 0 && keep[a - 1] && !starts(a) {
                a -= 1;
                dur += legs[a].dt as f64;
            }
            if dur >= p.min_run {
                break;
            }
            let fwd = b + 1 < n && !starts(b + 1);
            let back = a > 0 && !starts(a);
            if fwd {
                b += 1;
                keep[b] = true;
                dur += legs[b].dt as f64;
            }
            if back && dur < p.min_run {
                a -= 1;
                keep[a] = true;
                dur += legs[a].dt as f64;
            }
            if !fwd && !back {
                break;
            }
        }
        i = b + 1;
    }
    // the extensions may stop a few legs short of the next run
    close_holes(legs, &mut keep, p.close);
    keep
}

/// The exemplars of `flights` (name and legs of each flight, in the frame): the kept legs, with
/// their weight in `radius` and `FLAG_CHAIN_START` at the start of every run.
pub fn select(flights: &[(String, &[Leg])], frame: &Frame, p: &Params) -> (Vec<Leg>, Stats) {
    assert!(p.cell > 0.0 && p.cell_z > 0.0, "the bins need a size");
    assert!(
        2.0 * frame.hw.max(frame.hh) / p.cell < 65536.0 && frame.zmax / p.cell_z < 256.0,
        "too many bins for their key"
    );
    let binner = Binner {
        cell: p.cell,
        cell_z: p.cell_z,
        hw: frame.hw,
        hh: frame.hh,
    };
    let hashes: Vec<u32> = flights.iter().map(|(name, _)| flight_hash(name, p.seed)).collect();

    // flights and flight time per bin, and the flights selected in each bin
    let mut visits: Vec<(u64, u32, u32, f32)> = flights
        .par_iter()
        .enumerate()
        .flat_map_iter(|(f, (_, legs))| {
            let h = hashes[f];
            binner.flight_bins(legs, None).into_iter().map(move |(b, dt)| (b, h, f as u32, dt))
        })
        .collect();
    visits.par_sort_unstable_by_key(|v| (v.0, v.1, v.2));
    let mut time: HashMap<u64, f64> = HashMap::new();
    let mut selected: Vec<Vec<u64>> = vec![Vec::new(); flights.len()];
    let mut i = 0;
    while i < visits.len() {
        let bin = visits[i].0;
        let mut j = i;
        while j < visits.len() && visits[j].0 == bin {
            j += 1;
        }
        let n = (j - i) as u32;
        time.insert(bin, visits[i..j].iter().map(|v| v.3 as f64).sum());
        for v in &visits[i..i + quota(n, p.quota_cap) as usize] {
            selected[v.2 as usize].push(bin);
        }
        i = j;
    }
    drop(visits);

    let masks: Vec<Vec<bool>> = flights
        .par_iter()
        .zip(selected.par_iter_mut())
        .map(|((_, legs), sel)| {
            if sel.is_empty() {
                return Vec::new();
            }
            sel.sort_unstable();
            keep_mask(legs, sel, &binner, p)
        })
        .collect();
    drop(selected);

    // flight time kept per bin
    let kept_bins: Vec<Vec<(u64, f32)>> = flights
        .par_iter()
        .zip(masks.par_iter())
        .map(|((_, legs), mask)| {
            if mask.is_empty() {
                return Vec::new();
            }
            binner.flight_bins(legs, Some(mask))
        })
        .collect();
    let mut kept: HashMap<u64, f64> = HashMap::new();
    for (b, dt) in kept_bins.iter().flatten() {
        *kept.entry(*b).or_insert(0.0) += *dt as f64;
    }
    drop(kept_bins);

    // weights, smoothed along each run
    let parts: Vec<(Vec<Leg>, Vec<f64>)> = flights
        .par_iter()
        .zip(masks.par_iter())
        .map(|((_, legs), mask)| {
            let mut out = Vec::new();
            let mut runs = Vec::new();
            let mut bins = Vec::new();
            let mut i = 0;
            while i < mask.len() {
                if !mask[i] {
                    i += 1;
                    continue;
                }
                let mut j = i + 1;
                while j < mask.len() && mask[j] && legs[j].flags & FLAG_CHAIN_START == 0 {
                    j += 1;
                }
                // weight and middle time of each leg of the run
                let mut lw = Vec::with_capacity(j - i);
                let mut mid = Vec::with_capacity(j - i);
                let mut t = 0.0;
                for g in &legs[i..j] {
                    bins.clear();
                    binner.bins(g, &mut bins);
                    let w = bins.iter().map(|b| time[b] / kept[b]).sum::<f64>() / bins.len() as f64;
                    lw.push(w);
                    mid.push(t + g.dt as f64 / 2.0);
                    t += g.dt as f64;
                }
                runs.push(t);
                let (mut a, mut b) = (0, 0);
                let (mut sum, mut sum_dt) = (0.0, 0.0);
                for k in 0..j - i {
                    while b < j - i && mid[b] <= mid[k] + p.smooth {
                        let dt = legs[i + b].dt as f64;
                        sum += lw[b] * dt;
                        sum_dt += dt;
                        b += 1;
                    }
                    while mid[a] < mid[k] - p.smooth {
                        let dt = legs[i + a].dt as f64;
                        sum -= lw[a] * dt;
                        sum_dt -= dt;
                        a += 1;
                    }
                    let mut g = legs[i + k];
                    g.radius = weight_byte(sum / sum_dt);
                    g.flags = if k == 0 { g.flags | FLAG_CHAIN_START } else { g.flags };
                    out.push(g);
                }
                i = j;
            }
            (out, runs)
        })
        .collect();

    let mut stats = Stats {
        bins: time.len(),
        seconds_all: flights
            .par_iter()
            .map(|(_, legs)| legs.iter().map(|g| g.dt as f64).sum::<f64>())
            .sum(),
        ..Stats::default()
    };
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
    let mut runs = Vec::new();
    for (legs, r) in parts {
        if legs.is_empty() {
            continue;
        }
        stats.flights += 1;
        stats.seconds_weighted +=
            legs.iter().map(|g| 2f64.powf(g.radius as f64 / 16.0) * g.dt as f64).sum::<f64>();
        runs.extend(r);
        out.extend(legs);
    }
    stats.runs = runs.len();
    stats.seconds = runs.iter().sum();
    stats.weight_max = out.iter().map(|g| g.radius).max().map_or(1.0, |b| 2f64.powf(b as f64 / 16.0));
    runs.sort_unstable_by(|a, b| a.total_cmp(b));
    let mut acc = 0.0;
    for r in &runs {
        acc += r;
        if acc >= stats.seconds / 2.0 {
            stats.run_median = *r;
            break;
        }
    }
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::RegionDef;

    fn frame() -> Frame {
        Frame::new(&RegionDef {
            title: None,
            bbox: [5.3, 44.8, 7.2, 46.4],
            zmax: None,
        })
    }

    fn params() -> Params {
        Params {
            cell: 500.0,
            cell_z: 200.0,
            quota_cap: 16,
            close: 60.0,
            min_run: 0.0,
            smooth: 60.0,
            seed: 1,
        }
    }

    /// A flight of `n` legs of 100 m and 10 s towards the east from `(x, y)`.
    fn flight(x: i32, y: i32, n: usize) -> Vec<Leg> {
        (0..n)
            .map(|k| Leg {
                x: x + 100 * k as i32,
                y,
                z: 1000,
                dx: 100,
                dt: 10,
                flags: if k == 0 { FLAG_CHAIN_START } else { 0 },
                ..Leg::default()
            })
            .collect()
    }

    #[test]
    fn quota_grows_slowly() {
        assert_eq!(quota(1, 16), 1);
        assert_eq!(quota(8, 16), 1);
        assert_eq!(quota(9, 16), 2);
        assert_eq!(quota(100, 16), 5);
        assert_eq!(quota(1_000_000, 16), 16);
        assert_eq!(weight_byte(1.0), 0);
        assert_eq!(weight_byte(4.0), 32);
    }

    #[test]
    fn a_corridor_keeps_few_flights_and_a_lone_flight_stays() {
        let f = frame();
        // 100 flights along the same line, one alone 20 km north
        let mut all: Vec<(String, Vec<Leg>)> =
            (0..100).map(|k| (format!("c{k}"), flight(0, k % 50, 60))).collect();
        all.push(("alone".into(), flight(0, 20_000, 60)));
        let flights: Vec<(String, &[Leg])> =
            all.iter().map(|(n, l)| (n.clone(), l.as_slice())).collect();
        let (legs, stats) = select(&flights, &f, &params());
        // quota(100) = 5 flights of the corridor, and the lone one, whole
        assert_eq!(stats.flights, 6);
        assert_eq!(legs.len(), 6 * 60);
        assert_eq!(stats.runs, 6);
        assert_eq!(legs.iter().filter(|g| g.flags & FLAG_CHAIN_START != 0).count(), 6);
        let alone: Vec<&Leg> = legs.iter().filter(|g| g.y == 20_000).collect();
        assert_eq!(alone.len(), 60);
        assert!(alone.iter().all(|g| g.radius == 0));
        // the others weigh 100 / 5 flights each
        let w = weight_byte(100.0 / 5.0);
        assert!(legs.iter().filter(|g| g.y < 100).all(|g| g.radius == w));
        assert!((stats.seconds_weighted / stats.seconds_all - 1.0).abs() < 0.02);
    }

    #[test]
    fn opposite_headings_do_not_share_a_bin() {
        let f = frame();
        let east = flight(0, 0, 30);
        let west: Vec<Leg> = east
            .iter()
            .rev()
            .enumerate()
            .map(|(k, g)| Leg {
                x: g.x + 100,
                dx: -100,
                flags: if k == 0 { FLAG_CHAIN_START } else { 0 },
                ..*g
            })
            .collect();
        let flights: Vec<(String, &[Leg])> = vec![("e".into(), &east), ("w".into(), &west)];
        let (legs, stats) = select(&flights, &f, &params());
        assert_eq!(stats.flights, 2);
        assert_eq!(legs.len(), 60);
        assert!(legs.iter().all(|g| g.radius == 0));
    }

    #[test]
    fn short_runs_are_extended_and_holes_closed() {
        let f = frame();
        let binner = Binner { cell: 500.0, cell_z: 200.0, hw: f.hw, hh: f.hh };
        let legs = flight(0, 0, 100); // 10 km, 1000 s
        let mut bins = Vec::new();
        binner.bins(&legs[50], &mut bins);
        let mut p = params();
        p.min_run = 200.0;
        let mask = keep_mask(&legs, &bins, &binner, &p);
        let kept = mask.iter().filter(|&&k| k).count();
        assert!((20..=22).contains(&kept), "{kept}");
        assert!(mask[50]);
        // selected in two bins 1 km apart: the hole (5 legs, 50 s) is closed
        let mut two = bins.clone();
        binner.bins(&legs[60], &mut two);
        two.sort_unstable();
        p.min_run = 0.0;
        let mask = keep_mask(&legs, &two, &binner, &p);
        let (a, b) = (mask.iter().position(|&k| k).unwrap(), mask.iter().rposition(|&k| k).unwrap());
        assert!(mask[a..=b].iter().all(|&k| k));
        assert_eq!(b - a + 1, 15);
        // two runs extended towards each other do not stop a few legs apart
        let mut far = bins.clone();
        binner.bins(&legs[85], &mut far);
        far.sort_unstable();
        p.min_run = 240.0;
        let mask = keep_mask(&legs, &far, &binner, &p);
        let holes = mask.windows(2).filter(|w| w[0] && !w[1]).count();
        let last = mask.iter().rposition(|&k| k).unwrap();
        let first = mask.iter().position(|&k| k).unwrap();
        let inner = (first..last).filter(|&i| !mask[i]).count();
        assert!(inner == 0 || inner >= 6, "{holes} holes, {inner} legs");
    }

    #[test]
    fn weights_follow_the_flight_time_with_extended_runs() {
        let f = frame();
        // a busy corridor and a quiet one crossing it, runs extended to 240 s
        let mut all: Vec<(String, Vec<Leg>)> =
            (0..200).map(|k| (format!("a{k}"), flight(-3000, k % 40, 80))).collect();
        for k in 0..12 {
            let north: Vec<Leg> = flight(0, 0, 80)
                .iter()
                .enumerate()
                .map(|(i, g)| Leg { x: k * 30, y: -4000 + 100 * i as i32, dx: 0, dy: 100, ..*g })
                .collect();
            all.push((format!("b{k}"), north));
        }
        let flights: Vec<(String, &[Leg])> =
            all.iter().map(|(n, l)| (n.clone(), l.as_slice())).collect();
        let mut p = params();
        p.min_run = 240.0;
        let (legs, stats) = select(&flights, &f, &p);
        assert!(stats.flights < 40, "{}", stats.flights);
        assert!((stats.seconds_weighted / stats.seconds_all - 1.0).abs() < 0.05);
        let stored: f64 = legs.iter().map(|g| 2f64.powf(g.radius as f64 / 16.0) * g.dt as f64).sum();
        assert!((stored - stats.seconds_weighted).abs() < 1e-6);
        // the same flights are favoured with larger bins
        p.cell = 2000.0;
        let (_, coarse) = select(&flights, &f, &p);
        assert!(coarse.flights <= stats.flights);
    }
}
