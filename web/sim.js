// Particle simulation, on the CPU: a particle is born at a random time of a random flight and
// follows its legs. Every frame the position of each particle is written in one layer of `hist`,
// a ring of K layers that the renderer reads as the trail, and its colour attributes in `attr`.
//
// A weighted list of legs (exemplars) gives each leg the number of flights it stands for, w. With
// the balance g, a particle is born on a leg with a probability proportional to dt · w^g and is
// drawn with the mass w^(1-g): g = 1 puts the particles where the flights are, g = 0 spreads them
// evenly over the exemplars and shows the traffic by the size of the trails only.

const FLAG_CHAIN_START = 1;
// A particle that reaches the end of its legs stops there and fades out over FADE seconds: the
// renderer fades a trail over the last fifth of its life.
const FADE = 0.15;

function upperBound(a, v, lo, hi) {
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (a[mid] <= v) lo = mid + 1; else hi = mid;
  }
  return lo;
}

// atan2 within 0.01 rad (the heading only chooses a colour); much cheaper than Math.atan2, which
// counts when a particle enters a new leg at almost every step (legs of one second).
function fastAtan2(y, x) {
  const ax = Math.abs(x), ay = Math.abs(y);
  const hi = ax > ay ? ax : ay;
  if (hi === 0) return 0;
  const q = (ax > ay ? ay : ax) / hi, q2 = q * q;
  let a = q * (0.9998660 + q2 * (-0.3302995 + q2 * (0.1801410 + q2 * (-0.0851330 + q2 * 0.0208351))));
  if (ay > ax) a = Math.PI / 2 - a;
  if (x < 0) a = Math.PI - a;
  return y < 0 ? -a : a;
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
    this.speed = 250;     // flight seconds per second
    this.lifetime = 1;    // seconds
    this.trail = 0.2;     // duration of the trail, seconds
    this.balance = 0.5;   // share of the weight of a leg shown by the number of particles
    this.clock = 0;       // time since the last point of the trail
    // state
    const m = this.max;
    this.age = new Float32Array(m).fill(1);
    this.life = new Float32Array(m);
    this.ticks = new Uint8Array(m);
    this.leg = new Int32Array(m);
    this.tl = new Float32Array(m);
    this.dead = new Uint8Array(m); // stopped at the end of its legs, fading out
    // by weight byte (16 · log2 w): w^balance, and the mass w^(1 - balance) as 16 · log2
    this.spawnWeight = new Float64Array(256).fill(1);
    this.massCode = new Uint8Array(256);
    // copy of the current leg of each particle (x, y, z, dx, dy, dz, dt, mass code, two unused,
    // solar time, heading), so that the hot loop does not jump around the list of legs
    this.cache = new Float32Array(m * 12);

    this.setLegs(data.legs);
  }

  // Follow another list of legs; every particle is born again.
  setLegs(legs) {
    this.data.legs = legs;
    this.weighted = !!(legs.source && legs.source.weighted);
    this.setBalance(this.balance);
    this.reset();
  }

  // Share of the weight of a leg shown by the number of particles (the rest by their size).
  setBalance(g) {
    const legs = this.data.legs;
    this.balance = g;
    for (let b = 0; b < 256; b++) {
      this.spawnWeight[b] = this.weighted ? 2 ** (b / 16 * g) : 1;
      this.massCode[b] = this.weighted ? Math.max(0, Math.min(255, Math.round(b * (1 - g)))) : 0;
    }
    // cumulative weighted duration of the legs, to draw one at random
    const cumLegs = this.cumLegs && this.cumLegs.length === legs.n ? this.cumLegs : new Float64Array(legs.n);
    const sw = this.spawnWeight, weighted = this.weighted;
    let sum = 0, seconds = 0;
    for (let i = 0; i < legs.n; i++) {
      const dt = legs.i16[12 * i + 8];
      seconds += dt;
      sum += weighted ? dt * sw[legs.u8[24 * i + 20]] : dt;
      cumLegs[i] = sum;
    }
    this.cumLegs = cumLegs;
    this.legSampler = new Sampler(cumLegs);
    this.meanDt = seconds / Math.max(legs.n, 1); // mean duration of a leg, s
  }

  // Forget every particle: they are all born again at the next step.
  reset() {
    this.age.fill(1);
    this.life.fill(0);
  }

  spawnFlight(p) {
    const i = this.legSampler.draw();
    const legs = this.data.legs;
    const w = this.weighted ? this.spawnWeight[legs.u8[24 * i + 20]] : 1;
    this.tl[p] = Math.min(this.legSampler.rest / w, legs.i16[12 * i + 8] - 0.001);
    this.dead[p] = 0;
    this.enterLeg(p, i);
  }

  enterLeg(p, i) {
    const { i32, i16, u8 } = this.data.legs, c = this.cache, o = 12 * p, h = 12 * i;
    this.leg[p] = i;
    c[o] = i32[6 * i]; c[o + 1] = i32[6 * i + 1];
    c[o + 2] = i16[h + 4]; c[o + 3] = i16[h + 5]; c[o + 4] = i16[h + 6]; c[o + 5] = i16[h + 7];
    c[o + 6] = i16[h + 8]; c[o + 7] = this.massCode[u8[24 * i + 20]]; c[o + 10] = u8[24 * i + 22] / 6;
    c[o + 11] = fastAtan2(c[o + 4], c[o + 3]);
  }

  step(dt) {
    const { legs } = this.data;
    const u8 = legs.u8, i16 = legs.i16, cache = this.cache;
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
    const { age, life, ticks, leg, tl, dead } = this;
    let born = 0;

    // Legs of one second (IGC fixes) send almost every particle to a new leg at every step, in a
    // list far larger than the processor cache. Reading the next legs of a block of particles
    // first, in a loop without dependencies, lets these memory accesses overlap.
    const ahead = Math.round(dtf / this.meanDt); // 0 with long legs: nothing to read ahead
    let touched = 0;
    for (let p = 0; p < n; p++) {
      if ((p & 63) === 0 && ahead > 0 && ahead < 64) {
        const end = Math.min(p + 64, n);
        for (let q = p; q < end; q++) {
          const j = Math.min(leg[q] + ahead, nLegs - 1);
          touched += u8[24 * j] + u8[24 * j + 23];
        }
      }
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
      let t = tl[p] + (fresh || dead[p] ? 0 : dtf);
      if (t >= cache[o + 6]) {
        // walk the legs reading only their duration, and copy the one the particle ends in
        let i = leg[p], d = cache[o + 6], guard = 0;
        for (;;) {
          t -= d;
          i++;
          if (i >= nLegs || (u8[24 * i + 23] & FLAG_CHAIN_START) || guard++ > 256) { i = -1; break; }
          d = i16[12 * i + 8];
          if (t < d) break;
        }
        if (i < 0) {
          // end of the flight, of its part inside the region or of a run of exemplar legs: the
          // particle stops there and its trail fades out, then it is born again elsewhere
          const r = age[p] / life[p];
          if (r < 0.1) {
            // still fading in: nothing to fade out
            age[p] = 0;
            this.spawnFlight(p);
            t = tl[p];
            fresh = true;
          } else {
            // the rest of its life is the fade-out, FADE seconds at most
            dead[p] = 1;
            t = cache[o + 6] * 0.9999;
            life[p] = 5 * FADE;
            age[p] = Math.max(r, 0.8) * life[p];
          }
        } else {
          this.enterLeg(p, i);
        }
      }
      tl[p] = t;
      const dti = cache[o + 6], u = t / dti;
      x = cache[o] + u * cache[o + 3]; y = cache[o + 1] + u * cache[o + 4]; z = cache[o + 2] + u * cache[o + 5];
      const vz = cache[o + 5] / dti, tod = cache[o + 10];
      heading = cache[o + 11];
      if (fresh) { ticks[p] = 0; born++; } else if (advance && ticks[p] < kmax) ticks[p]++;
      const h = base + 4 * p, q = 4 * p;
      // fourth channel: points of the trail so far, and the mass code of the particle
      hist[h] = x; hist[h + 1] = y; hist[h + 2] = z; hist[h + 3] = ticks[p] + 64 * cache[o + 7];
      attr[q] = vz; attr[q + 1] = tod; attr[q + 2] = heading; attr[q + 3] = age[p] / life[p];
    }
    this.touched = touched; // keeps the reads above alive
    return born;
  }
}
