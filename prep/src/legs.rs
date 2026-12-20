//! Legs of a flight in the frame of a region, as the viewer animates them.

use std::f64::consts::PI;

use volight_core::geo::{from_igc_units, Projection};
use volight_core::igc::Track;
use volight_core::model::{Piece, Timeline};
use volight_core::Flight;

use crate::frame::Frame;

/// Largest displacement, duration or number of quarter turns stored in one leg (they are `i16`).
const SPAN_MAX: f64 = 30_000.0;
/// Legs faster than this are recording errors and are dropped.
const SPEED_MAX: f64 = 45.0;
const VZ_MAX: f64 = 15.0;
/// Shortest step kept inside a RAW element, s.
const RAW_STEP: f64 = 4.0;

/// Two fixes further apart than this are not joined, s.
const FIX_GAP: f64 = 30.0;

pub const FLAG_CHAIN_START: u8 = 1;

/// One leg, 24 bytes in `legs.bin`: the particle goes from `(x, y, z)` to `(x + dx, …)` in `dt`
/// seconds. In a spiral (`turns != 0`, quarter turns, positive to the left) this is the path of the
/// centre and the glider is at `radius` from it, at angle `theta` when the leg starts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Leg {
    pub x: i32,
    pub y: i32,
    pub z: i16,
    pub dx: i16,
    pub dy: i16,
    pub dz: i16,
    pub dt: i16,
    pub turns: i16,
    /// m.
    pub radius: u8,
    /// 1/256 turn, zero towards east, counter-clockwise.
    pub theta: u8,
    /// Local solar time when the leg starts, in units of 10 minutes.
    pub tod: u8,
    /// `FLAG_CHAIN_START`: the leg does not continue the previous one of the list.
    pub flags: u8,
}

/// A leg before quantisation.
#[derive(Clone, Copy, Debug)]
pub struct RawLeg {
    pub a: [f64; 3],
    pub b: [f64; 3],
    /// Time of `a`, seconds since the start of the flight.
    pub ta: f64,
    pub dt: f64,
    /// Quarter turns.
    pub turns: f64,
    pub radius: f64,
    /// Angle of the glider around `a`, rad.
    pub theta: f64,
}

impl RawLeg {
    fn is_sane(&self) -> bool {
        let h = (self.b[0] - self.a[0]).hypot(self.b[1] - self.a[1]);
        self.dt > 0.0
            && h <= SPEED_MAX * self.dt
            && (self.b[2] - self.a[2]).abs() <= VZ_MAX * self.dt
    }
}

/// The legs of `flight` in the frame of the region, in time order. A hole in the returned sequence
/// (gap, ground, dropped leg) shows as a leg starting later than the previous one ends.
pub fn flight_legs(flight: &Flight, frame: &Frame) -> Vec<RawLeg> {
    let own = Projection::new(from_igc_units(flight.lat0), from_igc_units(flight.lon0));
    let to_frame = |p: [f64; 3]| -> [f64; 3] {
        let (lat, lon) = own.inverse(p[0], p[1]);
        let (x, y) = frame.proj.forward(lat, lon);
        [x, y, p[2]]
    };
    let f3 = |p: &[i64; 3]| [p[0] as f64, p[1] as f64, p[2] as f64];
    let mut out = Vec::new();
    for piece in &Timeline::new(flight).pieces {
        match piece {
            Piece::Segment { ta, tb, a, b, .. } => out.push(RawLeg {
                a: to_frame(f3(a)),
                b: to_frame(f3(b)),
                ta: *ta as f64,
                dt: (tb - ta) as f64,
                turns: 0.0,
                radius: 0.0,
                theta: 0.0,
            }),
            Piece::Spiral(s) => {
                let entry = (s.entry.0 as f64, s.entry.1 as f64);
                let mut theta = if s.entry != (0, 0) {
                    (-entry.1).atan2(-entry.0)
                } else {
                    0.0
                };
                let omega = s.quarter_turns().abs() as f64 * PI / 2.0 / (s.tb - s.ta).max(1) as f64;
                for (j, g) in s.legs.iter().enumerate() {
                    let mut radius = g.dev_mean as f64;
                    if radius == 0.0 {
                        radius = entry.0.hypot(entry.1);
                    }
                    if omega > 0.0 && g.v_max > 0 {
                        radius = radius.min(g.v_max as f64 * 0.5 / omega);
                    }
                    out.push(RawLeg {
                        a: to_frame(s.knots[j]),
                        b: to_frame(s.knots[j + 1]),
                        ta: s.knots_t[j],
                        dt: g.dt as f64,
                        turns: g.turns as f64,
                        radius,
                        theta,
                    });
                    theta += g.turns as f64 * PI / 2.0;
                }
            }
            Piece::Raw { t, xyz, .. } => {
                let mut i = 0;
                while i + 1 < t.len() {
                    let mut j = i + 1;
                    while j + 1 < t.len() && t[j] - t[i] < RAW_STEP {
                        j += 1;
                    }
                    out.push(RawLeg {
                        a: to_frame(xyz[i]),
                        b: to_frame(xyz[j]),
                        ta: t[i],
                        dt: t[j] - t[i],
                        turns: 0.0,
                        radius: 0.0,
                        theta: 0.0,
                    });
                    i = j;
                }
            }
            Piece::Ground { .. } | Piece::Gap { .. } => {}
        }
    }
    out.retain(|g| g.is_sane() && frame.contains(g.a) && frame.contains(g.b));
    out
}

/// Time spans covered by `legs`, merged, in increasing order.
pub fn spans(legs: &[RawLeg]) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for g in legs {
        match out.last_mut() {
            Some(last) if g.ta <= last.1 + 0.5 => last.1 = last.1.max(g.ta + g.dt),
            _ => out.push((g.ta, g.ta + g.dt)),
        }
    }
    out
}

/// The fixes of an IGC track as straight legs in the frame of the region: one leg between two
/// valid fixes at least `step` seconds apart. Times are counted from `t0` (seconds since midnight
/// UTC of the date of the track). Only the legs whose middle is inside one of `spans` are kept, so
/// that the track covers the same moments as the Volight legs of the same flight.
pub fn igc_legs(
    track: &Track,
    frame: &Frame,
    t0: f64,
    spans: &[(f64, f64)],
    step: f64,
) -> Vec<RawLeg> {
    let gnss = track.alt_gnss.iter().any(|&z| z != 0);
    let alt = if gnss {
        &track.alt_gnss
    } else {
        &track.alt_baro
    };
    let mut out = Vec::new();
    let mut prev: Option<(f64, [f64; 3])> = None;
    let mut s = 0;
    for (i, &z) in alt.iter().enumerate() {
        if !track.valid[i] {
            continue;
        }
        let t = track.t[i] as f64 - t0;
        let Some((tp, a)) = prev else {
            let (x, y) = frame.proj.forward(track.lat[i], track.lon[i]);
            prev = Some((t, [x, y, z as f64]));
            continue;
        };
        if t - tp < step.max(0.5) {
            continue;
        }
        let (x, y) = frame.proj.forward(track.lat[i], track.lon[i]);
        let b = [x, y, z as f64];
        prev = Some((t, b));
        let mid = (tp + t) / 2.0;
        while s < spans.len() && spans[s].1 < mid {
            s += 1;
        }
        if t - tp > FIX_GAP || s == spans.len() || spans[s].0 > mid {
            continue;
        }
        out.push(RawLeg {
            a,
            b,
            ta: tp,
            dt: t - tp,
            turns: 0.0,
            radius: 0.0,
            theta: 0.0,
        });
    }
    out.retain(|g| g.is_sane() && frame.contains(g.a) && frame.contains(g.b));
    out
}

/// Local solar time at longitude `lon`, `t` seconds after midnight UTC, in units of 10 minutes.
pub fn solar_tod(t: f64, lon: f64) -> u8 {
    let h = (t / 3600.0 + lon / 15.0).rem_euclid(24.0);
    ((h * 6.0) as u8).min(143)
}

/// Quantises the legs of one flight and appends them to `out`. `t0` is the UTC time of the start
/// of the flight in seconds, `lon` the longitude used for the solar time.
pub fn quantise(legs: &[RawLeg], t0: f64, lon: f64, out: &mut Vec<Leg>) {
    let r = |v: f64| v.round() as i64;
    // time at which the previous leg ends: a leg starting then continues it, even if it starts a
    // little away (the link between a glide and the centre of a spiral)
    let mut end: Option<f64> = None;
    for g in legs {
        let d = [g.b[0] - g.a[0], g.b[1] - g.a[1], g.b[2] - g.a[2]];
        let span = d
            .iter()
            .fold(g.dt.max(g.turns.abs()), |m, v| m.max(v.abs()));
        let n = (span / SPAN_MAX).ceil().max(1.0) as usize;
        for k in 0..n {
            let (u0, u1) = (k as f64 / n as f64, (k + 1) as f64 / n as f64);
            let at = |u: f64| {
                [
                    r(g.a[0] + u * d[0]),
                    r(g.a[1] + u * d[1]),
                    r(g.a[2] + u * d[2]),
                ]
            };
            let (a, b) = (at(u0), at(u1));
            let dt = (r(g.dt * u1) - r(g.dt * u0)).max(1);
            let turns = r(g.turns * u1) - r(g.turns * u0);
            let theta = (g.theta + g.turns * u0 * PI / 2.0) / (2.0 * PI);
            let chain_start = k == 0 && !end.is_some_and(|t| (t - g.ta).abs() < 1.5);
            out.push(Leg {
                x: a[0] as i32,
                y: a[1] as i32,
                z: a[2] as i16,
                dx: (b[0] - a[0]) as i16,
                dy: (b[1] - a[1]) as i16,
                dz: (b[2] - a[2]) as i16,
                dt: dt as i16,
                turns: turns as i16,
                radius: g.radius.round().clamp(0.0, 255.0) as u8,
                theta: (theta.rem_euclid(1.0) * 256.0) as u8,
                tod: solar_tod(t0 + g.ta + g.dt * u0, lon),
                flags: if chain_start { FLAG_CHAIN_START } else { 0 },
            });
        }
        end = Some(g.ta + g.dt);
    }
}

/// `legs.bin`: 24 bytes per leg, little-endian: `x, y` as `i32`, then `z, dx, dy, dz, dt, turns` as
/// `i16`, then `radius, theta, tod, flags` as `u8`.
pub fn to_bytes(legs: &[Leg]) -> Vec<u8> {
    let mut out = Vec::with_capacity(legs.len() * 24);
    for g in legs {
        out.extend_from_slice(&g.x.to_le_bytes());
        out.extend_from_slice(&g.y.to_le_bytes());
        for v in [g.z, g.dx, g.dy, g.dz, g.dt, g.turns] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&[g.radius, g.theta, g.tod, g.flags]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(a: [f64; 3], b: [f64; 3], ta: f64, dt: f64) -> RawLeg {
        RawLeg {
            a,
            b,
            ta,
            dt,
            turns: 0.0,
            radius: 0.0,
            theta: 0.0,
        }
    }

    #[test]
    fn chain_and_holes() {
        let legs = [
            seg([0.0, 0.0, 1000.0], [100.4, 0.0, 990.0], 0.0, 10.0),
            seg([100.4, 0.0, 990.0], [100.4, 50.0, 1000.0], 10.0, 5.0),
            seg([500.0, 0.0, 990.0], [600.0, 0.0, 1000.0], 100.0, 10.0),
        ];
        let mut out = Vec::new();
        quantise(&legs, 12.0 * 3600.0, 15.0, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].flags, FLAG_CHAIN_START);
        assert_eq!(out[1].flags, 0);
        assert_eq!(out[2].flags, FLAG_CHAIN_START); // 85 s later
        assert_eq!((out[0].dx, out[0].dz, out[0].dt), (100, -10, 10));
        assert_eq!((out[1].x, out[1].dy), (100, 50));
        assert_eq!(out[0].tod, 13 * 6);
    }

    #[test]
    fn igc_fixes_follow_the_spans() {
        use crate::frame::RegionDef;
        let frame = Frame::new(&RegionDef {
            title: None,
            bbox: [5.0, 45.0, 6.0, 46.0],
            zmax: Some(5000.0),
        });
        let n = 100;
        let track = Track {
            date: volight_core::date::Date::new(2024, 7, 1).unwrap(),
            t: (0..n).map(|i| 40_000 + i).collect(),
            lat: (0..n).map(|i| 45.5 + i as f64 * 1e-4).collect(),
            lon: vec![5.5; n as usize],
            alt_baro: vec![0; n as usize],
            alt_gnss: (0..n).map(|i| 1500 + i).collect(),
            valid: (0..n).map(|i| i != 25).collect(),
            meta: Default::default(),
            src_hash: [0; 8],
        };
        // flight starts at 40 010 s; Volight covers 0 to 20 s and 50 to 60 s of it
        let sp = spans(&[
            seg([0.0; 3], [0.0; 3], 0.0, 12.0),
            seg([0.0; 3], [0.0; 3], 12.0, 8.0),
            seg([0.0; 3], [0.0; 3], 50.0, 10.0),
        ]);
        assert_eq!(sp, vec![(0.0, 20.0), (50.0, 60.0)]);
        let legs = igc_legs(&track, &frame, 40_010.0, &sp, 1.0);
        assert_eq!(legs.len(), 29); // 18 legs of one second and one of 2 s (invalid fix), then 10
        assert!(legs.iter().all(|g| g.ta >= 0.0 && g.ta + g.dt <= 60.0));
        assert_eq!(legs.iter().map(|g| g.dt).sum::<f64>(), 30.0);
        assert!((legs[0].b[1] - legs[0].a[1] - 11.1).abs() < 0.2);
        assert_eq!(legs[0].b[2] - legs[0].a[2], 1.0);
        assert_eq!(igc_legs(&track, &frame, 40_010.0, &sp, 5.0).len(), 6);
    }

    #[test]
    fn long_leg_is_split() {
        let legs = [seg(
            [0.0, 0.0, 1000.0],
            [70_000.0, 0.0, 1000.0],
            0.0,
            7000.0,
        )];
        let mut out = Vec::new();
        quantise(&legs, 0.0, 0.0, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out.iter().map(|g| g.dx as i64).sum::<i64>(), 70_000);
        assert_eq!(out.iter().map(|g| g.dt as i64).sum::<i64>(), 7000);
        assert!(out[1].flags == 0 && out[2].flags == 0);
        assert_eq!(out[1].x, out[0].x + out[0].dx as i32);
    }

    #[test]
    fn spiral_angle_follows_the_turns() {
        let mut g = seg([0.0, 0.0, 1000.0], [10.0, 0.0, 1100.0], 0.0, 60.0);
        g.turns = 6.0;
        g.radius = 30.0;
        g.theta = PI / 2.0;
        let mut h = g;
        h.a = g.b;
        h.b = [20.0, 0.0, 1200.0];
        h.ta = 60.0;
        h.theta = g.theta + g.turns * PI / 2.0;
        let mut out = Vec::new();
        quantise(&[g, h], 0.0, 0.0, &mut out);
        assert_eq!((out[0].turns, out[0].radius, out[0].theta), (6, 30, 64));
        assert_eq!(out[1].theta, 192); // a quarter turn, then six more
        assert_eq!(out[1].flags, 0);
    }

    #[test]
    fn layout() {
        let g = Leg {
            x: 1,
            y: -2,
            z: 3,
            dx: 4,
            dy: 5,
            dz: 6,
            dt: 7,
            turns: -8,
            radius: 9,
            theta: 10,
            tod: 11,
            flags: 1,
        };
        let b = to_bytes(&[g, g]);
        assert_eq!(b.len(), 48);
        assert_eq!(&b[4..8], &(-2i32).to_le_bytes());
        assert_eq!(&b[8..10], &3i16.to_le_bytes());
        assert_eq!(&b[18..20], &(-8i16).to_le_bytes());
        assert_eq!(&b[20..24], &[9, 10, 11, 1]);
        assert_eq!(&b[24..28], &1i32.to_le_bytes());
    }
}
