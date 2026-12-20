// Particle simulation, on the CPU: a particle is born at a random time of a random flight and
// follows its legs. Every frame the position of each particle is written in one layer of `hist`,
// a ring of K layers that the renderer reads as the trail, and its colour attributes in `attr`.

const TAU = 2 * Math.PI;
const FLAG_CHAIN_START = 1;

// Sine table: Math.sin and Math.cos would take most of the time of a step.
const TABLE = 4096;
const SIN = new Float32Array(TABLE);
for (let i = 0; i < TABLE; i++) SIN[i] = Math.sin(i * TAU / TABLE);
const TO_INDEX = TABLE / TAU;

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

    // cumulative duration of the legs, to draw one at random
    const { legs } = data;
    const cumLegs = new Float64Array(legs.n);
    let sum = 0;
    for (let i = 0; i < legs.n; i++) { sum += legs.i16[12 * i + 8]; cumLegs[i] = sum; }
    this.legSampler = new Sampler(cumLegs);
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

  step(dt) {
    const { legs } = this.data;
    const u8 = legs.u8, cache = this.cache, spirals = this.spirals;
    const dtf = dt * this.speed;
    // the head of the trail is rewritten at every step; a new point starts every trail / K seconds
    this.clock += dt;
    const advance = this.clock >= this.trail / this.K;
    if (advance) { this.clock = 0; this.cur = (this.cur + 1) % this.K; }
    const hist = this.hist, attr = this.attr;
    const base = this.cur * this.W * this.H * 4;
    const kmax = this.K - 1;
    const nLegs = legs.n, n = this.n, lifetime = this.lifetime;
    // typed arrays in locals: the loop below is the hot path
    const { age, life, ticks, leg, tl } = this;
    let born = 0;

    for (let p = 0; p < n; p++) {
      let fresh = false;
      age[p] += dt;
      if (age[p] >= life[p]) {
        // first birth: a random age, so that the particles do not all die together
        const first = life[p] === 0;
        life[p] = lifetime * (0.6 + 0.8 * Math.random());
        age[p] = first ? Math.random() * life[p] : 0;
        this.spawnFlight(p);
        fresh = true;
      }
      let x, y, z, heading;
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
      const vz = cache[o + 5] / dti, tod = cache[o + 10];
      if (turns !== 0 && spirals) {
        const a = cache[o + 9] + u * turns * (Math.PI / 2);
        const r = cache[o + 8], k = (a * TO_INDEX) | 0;
        x += r * SIN[(k + TABLE / 4) & (TABLE - 1)]; y += r * SIN[k & (TABLE - 1)];
        heading = a + (turns > 0 ? Math.PI / 2 : -Math.PI / 2);
      } else {
        heading = cache[o + 11];
      }
      if (fresh) { ticks[p] = 0; born++; } else if (advance && ticks[p] < kmax) ticks[p]++;
      const h = base + 4 * p, q = 4 * p;
      hist[h] = x; hist[h + 1] = y; hist[h + 2] = z; hist[h + 3] = ticks[p];
      attr[q] = vz; attr[q + 1] = tod; attr[q + 2] = heading; attr[q + 3] = age[p] / life[p];
    }
    return born;
  }
}
