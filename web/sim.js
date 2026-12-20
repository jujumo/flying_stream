// Particle simulation, on the CPU. Two modes:
// - "flights": a particle is born at a random time of a random flight and follows its legs;
// - "flow": a particle is born in a voxel of the flow grid and is carried by the mean velocity of
//   one class of traffic (eight headings and the thermals), changing class from voxel to voxel.
// Every frame the position of each particle is written in one layer of `hist`, a ring of K layers
// that the renderer reads as the trail, and its colour attributes in `attr`.

const TAU = 2 * Math.PI;
const THERMAL = 8;
const FLAG_CHAIN_START = 1;
// Circle drawn by a particle climbing in a thermal of the flow: radius (m) and period (s).
const FLOW_RADIUS = 40;
const FLOW_PERIOD = 22;

// Sine table: Math.sin, Math.cos and Math.atan2 would take most of the time of a step.
const TABLE = 4096;
const SIN = new Float32Array(TABLE);
for (let i = 0; i < TABLE; i++) SIN[i] = Math.sin(i * TAU / TABLE);
const TO_INDEX = TABLE / TAU;

// atan2 within 0.005 rad, enough for a colour.
function fastAtan2(y, x) {
  const ax = Math.abs(x), ay = Math.abs(y);
  const hi = ax > ay ? ax : ay;
  if (hi === 0) return 0;
  const a = (ax > ay ? ay : ax) / hi, q = a * a;
  let r = ((-0.0464964749 * q + 0.15931422) * q - 0.327622764) * q * a + a;
  if (ay > ax) r = Math.PI / 2 - r;
  if (x < 0) r = Math.PI - r;
  return y < 0 ? -r : r;
}

function upperBound(a, v, lo, hi) {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (a[mid] <= v) lo = mid + 1; else hi = mid;
  }
  return lo;
}

// Draws an index at random with a probability proportional to its weight. `cum` is the running
// sum of the weights; a table of BUCKETS entry points keeps the search inside a few cache lines.
const BUCKETS = 1 << 16;
class Sampler {
  constructor(cum) {
    this.cum = cum;
    this.n = cum.length;
    this.total = cum[this.n - 1];
    this.lut = new Uint32Array(BUCKETS + 1);
    let i = 0;
    for (let b = 0; b <= BUCKETS; b++) {
      const v = b * this.total / BUCKETS;
      while (i < this.n && cum[i] <= v) i++;
      this.lut[b] = i;
    }
  }

  // Returns the index; `this.rest` is how far into its weight the draw fell.
  draw() {
    const f = Math.random() * BUCKETS, b = Math.min(f | 0, BUCKETS - 1);
    const r = f * this.total / BUCKETS;
    const i = Math.min(upperBound(this.cum, r, this.lut[b], Math.min(this.lut[b + 1] + 1, this.n)), this.n - 1);
    this.rest = Math.max(0, r - (i ? this.cum[i - 1] : 0));
    return i;
  }
}

export class Particles {
  constructor(data, W, H, K) {
    this.data = data;
    this.W = W; this.H = H; this.K = K;
    this.max = W * H;
    this.hist = new Float32Array(W * H * K * 4);
    this.attr = new Float32Array(W * H * 4);
    this.cur = 0;
    // settings
    this.n = 0;
    this.mode = 'flights';
    this.speed = 200;     // flight seconds per second
    this.lifetime = 6;    // seconds
    this.trail = 0.5;     // duration of the trail, seconds
    this.clock = 0;       // time since the last point of the trail
    this.spirals = true;
    // state
    const m = this.max;
    this.age = new Float32Array(m).fill(1);
    this.life = new Float32Array(m);
    this.ticks = new Uint8Array(m);
    this.leg = new Int32Array(m);
    this.tl = new Float32Array(m);
    // copy of the current leg of each particle (x, y, z, dx, dy, dz, dt, turns, radius, angle,
    // solar time, heading), so that the hot loop does not jump around the list of legs
    this.cache = new Float32Array(m * 12);
    this.px = new Float32Array(m); this.py = new Float32Array(m); this.pz = new Float32Array(m);
    this.vx = new Float32Array(m); this.vy = new Float32Array(m); this.vz = new Float32Array(m);
    // velocity of the current voxel, which the particle velocity tends to
    this.tx = new Float32Array(m); this.ty = new Float32Array(m); this.tz = new Float32Array(m);
    this.sec = new Int8Array(m);
    this.vox = new Int32Array(m);
    this.phase = new Float32Array(m);

    // cumulative duration of the legs and weight of the flow entries, to draw them at random
    const { legs, flow } = data;
    const cumLegs = new Float64Array(legs.n);
    let sum = 0;
    for (let i = 0; i < legs.n; i++) { sum += legs.i16[12 * i + 8]; cumLegs[i] = sum; }
    this.legSampler = new Sampler(cumLegs);
    const cumFlow = new Float64Array(flow.n);
    this.weight = new Float32Array(256);
    for (let c = 0; c < 256; c++) this.weight[c] = 2 ** (c / 12) - 1;
    sum = 0;
    for (let e = 0; e < flow.n; e++) { sum += this.weight[flow.w[e]]; cumFlow[e] = sum; }
    this.flowSampler = new Sampler(cumFlow);
    // voxel of each flow entry
    this.entryVoxel = new Uint32Array(flow.n);
    for (let v = 0; v + 1 < flow.start.length; v++) {
      for (let e = flow.start[v]; e < flow.start[v + 1]; e++) this.entryVoxel[e] = v;
    }
  }

  // Forget every particle: they are all born again at the next step.
  reset() {
    this.age.fill(1);
    this.life.fill(0);
  }

  spawnFlight(p) {
    const i = this.legSampler.draw();
    this.tl[p] = Math.min(this.legSampler.rest, this.data.legs.i16[12 * i + 8] - 0.001);
    this.enterLeg(p, i);
  }

  enterLeg(p, i) {
    const { i32, i16, u8 } = this.data.legs, c = this.cache, o = 12 * p, h = 12 * i;
    this.leg[p] = i;
    c[o] = i32[6 * i]; c[o + 1] = i32[6 * i + 1];
    c[o + 2] = i16[h + 4]; c[o + 3] = i16[h + 5]; c[o + 4] = i16[h + 6]; c[o + 5] = i16[h + 7];
    c[o + 6] = i16[h + 8]; c[o + 7] = i16[h + 9];
    c[o + 8] = u8[24 * i + 20]; c[o + 9] = u8[24 * i + 21] * (TAU / 256); c[o + 10] = u8[24 * i + 22] / 6;
    c[o + 11] = Math.atan2(c[o + 4], c[o + 3]);
  }

  spawnFlow(p) {
    const { flow, meta } = this.data, g = meta.grid;
    const e = this.flowSampler.draw();
    const v = this.entryVoxel[e];
    const ix = v % g.nx, iy = Math.floor(v / g.nx) % g.ny, iz = Math.floor(v / (g.nx * g.ny));
    this.px[p] = -meta.hw + (ix + Math.random()) * g.cell;
    this.py[p] = -meta.hh + (iy + Math.random()) * g.cell;
    this.pz[p] = (iz + Math.random()) * g.cell_z;
    this.vox[p] = v;
    this.sec[p] = flow.v[4 * e];
    this.vx[p] = flow.v[4 * e + 1] * g.v_unit;
    this.vy[p] = flow.v[4 * e + 2] * g.v_unit;
    this.vz[p] = flow.v[4 * e + 3] * g.vz_unit;
    this.phase[p] = Math.random() * TAU;
  }

  // Entry of voxel `v` a particle of class `s` continues in, or -1: drawn at random among the same
  // class, the two neighbouring headings and the thermals, by time flown.
  nextEntry(v, s) {
    const { start, v: fv, w } = this.data.flow;
    const a = start[v], b = start[v + 1];
    let total = 0;
    const cand = this._cand || (this._cand = new Float32Array(16));
    for (let e = a; e < b; e++) {
      const t = fv[4 * e];
      let k = 0;
      if (t === s) k = s === THERMAL ? 3 : 1;
      else if (s === THERMAL || t === THERMAL) k = 1;
      else if (((t - s + 8) & 7) === 1 || ((t - s + 8) & 7) === 7) k = 0.5;
      total += cand[e - a] = k * this.weight[w[e]];
    }
    if (total <= 0) return -1;
    let r = Math.random() * total;
    for (let e = a; e < b; e++) {
      r -= cand[e - a];
      if (r <= 0) return e;
    }
    return b - 1;
  }

  step(dt) {
    const { legs, flow, meta } = this.data, g = meta.grid;
    const u8 = legs.u8, cache = this.cache, fv = flow.v;
    const flights = this.mode === 'flights', spirals = this.spirals;
    const dtf = dt * this.speed;
    // the head of the trail is rewritten at every step; a new point starts every trail / K seconds
    this.clock += dt;
    const advance = this.clock >= this.trail / this.K;
    if (advance) { this.clock = 0; this.cur = (this.cur + 1) % this.K; }
    const hist = this.hist, attr = this.attr;
    const base = this.cur * this.W * this.H * 4;
    const kmax = this.K - 1;
    const blend = 1 - Math.exp(-dt * 8);
    const inv = 1 / g.cell, invz = 1 / g.cell_z;
    const { hw, hh } = meta, { nx, ny, nz, v_unit: vUnit, vz_unit: vzUnit } = g;
    const nLegs = legs.n, n = this.n, lifetime = this.lifetime, turn = dtf * (TAU / FLOW_PERIOD);
    // typed arrays in locals: the loop below is the hot path
    const { age, life, ticks, leg, tl, px, py, pz, vx, vy, vz: vzs, tx, ty, tz, sec, vox, phase } = this;
    let born = 0;

    for (let p = 0; p < n; p++) {
      let fresh = false;
      age[p] += dt;
      if (age[p] >= life[p]) {
        // first birth: a random age, so that the particles do not all die together
        const first = life[p] === 0;
        life[p] = lifetime * (0.6 + 0.8 * Math.random());
        age[p] = first ? Math.random() * life[p] : 0;
        if (flights) this.spawnFlight(p); else this.spawnFlow(p);
        fresh = true;
      }
      let x, y, z, vz, tod, heading;
      if (flights) {
        const o = 12 * p;
        let t = tl[p] + (fresh ? 0 : dtf);
        for (let guard = 0; t >= cache[o + 6]; guard++) {
          t -= cache[o + 6];
          const i = leg[p] + 1;
          if (i >= nLegs || (u8[24 * i + 23] & FLAG_CHAIN_START) || guard > 64) {
            // end of the flight, or of its part inside the region: born again elsewhere
            age[p] = 0;
            this.spawnFlight(p);
            t = tl[p];
            fresh = true;
            break;
          }
          this.enterLeg(p, i);
        }
        tl[p] = t;
        const dti = cache[o + 6], u = t / dti, turns = cache[o + 7];
        x = cache[o] + u * cache[o + 3]; y = cache[o + 1] + u * cache[o + 4]; z = cache[o + 2] + u * cache[o + 5];
        vz = cache[o + 5] / dti;
        tod = cache[o + 10];
        if (turns !== 0 && spirals) {
          const a = cache[o + 9] + u * turns * (Math.PI / 2);
          const r = cache[o + 8], k = (a * TO_INDEX) | 0;
          x += r * SIN[(k + TABLE / 4) & (TABLE - 1)]; y += r * SIN[k & (TABLE - 1)];
          heading = a + (turns > 0 ? Math.PI / 2 : -Math.PI / 2);
        } else {
          heading = cache[o + 11];
        }
      } else {
        if (!fresh) {
          px[p] += vx[p] * dtf; py[p] += vy[p] * dtf; pz[p] += vzs[p] * dtf;
        }
        const ix = Math.floor((px[p] + hw) * inv), iy = Math.floor((py[p] + hh) * inv);
        const iz = Math.floor(pz[p] * invz);
        let e = -1;
        if (ix >= 0 && iy >= 0 && iz >= 0 && ix < nx && iy < ny && iz < nz) {
          const v = (iz * ny + iy) * nx + ix;
          if (v === vox[p]) e = -2; else { e = this.nextEntry(v, sec[p]); vox[p] = v; }
        }
        if (e === -1) {
          age[p] = 0;
          this.spawnFlow(p);
          fresh = true;
        } else if (e >= 0) {
          sec[p] = fv[4 * e];
        }
        if (e >= 0) {
          tx[p] = fv[4 * e + 1] * vUnit;
          ty[p] = fv[4 * e + 2] * vUnit;
          tz[p] = fv[4 * e + 3] * vzUnit;
        } else if (fresh) {
          tx[p] = vx[p]; ty[p] = vy[p]; tz[p] = vzs[p];
        }
        vx[p] += (tx[p] - vx[p]) * blend;
        vy[p] += (ty[p] - vy[p]) * blend;
        vzs[p] += (tz[p] - vzs[p]) * blend;
        x = px[p]; y = py[p]; z = pz[p];
        vz = vzs[p];
        tod = -1;
        if (sec[p] === THERMAL && spirals) {
          let a = phase[p] + turn;
          if (a > TAU) a -= TAU * Math.floor(a / TAU);
          phase[p] = a;
          const k = (a * TO_INDEX) | 0;
          x += FLOW_RADIUS * SIN[(k + TABLE / 4) & (TABLE - 1)]; y += FLOW_RADIUS * SIN[k & (TABLE - 1)];
          heading = a + Math.PI / 2;
        } else {
          heading = fastAtan2(vy[p], vx[p]);
        }
      }
      if (fresh) { ticks[p] = 0; born++; } else if (advance && ticks[p] < kmax) ticks[p]++;
      const h = base + 4 * p, q = 4 * p;
      hist[h] = x; hist[h + 1] = y; hist[h + 2] = z; hist[h + 3] = ticks[p];
      attr[q] = vz; attr[q + 1] = tod; attr[q + 2] = heading; attr[q + 3] = age[p] / life[p];
    }
    return born;
  }
}
