// Loads the files written by flying-stream-prep for one region (see the README for their layout).

async function bytes(url, onProgress) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: ${res.status}`);
  const reader = res.body.getReader();
  const chunks = [];
  let n = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
    n += value.length;
    onProgress(value.length);
  }
  const out = new Uint8Array(n);
  let at = 0;
  for (const c of chunks) { out.set(c, at); at += c.length; }
  return out.buffer;
}

export async function loadRegion(base, onStatus) {
  const meta = await (await fetch(`${base}/meta.json`)).json();
  let loaded = 0;
  const progress = (n) => { loaded += n; onStatus(`Loading… ${(loaded / 1e6).toFixed(0)} MB`); };
  const get = (name) => bytes(`${base}/${name}`, progress);
  const none = Promise.resolve(null);
  const [legs, density, flow, terrain, water, labels] = await Promise.all([
    get('legs.bin'), get('density.bin'), get('flow.bin'),
    meta.terrain ? get('terrain.bin') : none,
    meta.terrain && meta.terrain.water ? get('water.bin') : none,
    meta.labels ? fetch(`${base}/labels.json`).then((r) => r.json()) : Promise.resolve([]),
  ]);
  const n = meta.legs;
  const nv = meta.grid.nx * meta.grid.ny * meta.grid.nz;
  const ne = meta.grid.flow_entries;
  return {
    meta,
    labels,
    // 24 bytes per leg, read through three views of the same buffer; for leg i:
    // x = i32[6i], y = i32[6i+1]; z, dx, dy, dz, dt, turns = i16[12i+4 … 12i+9];
    // radius, theta, tod, flags = u8[24i+20 … 24i+23]
    legs: { n, i32: new Int32Array(legs, 0, 6 * n), i16: new Int16Array(legs, 0, 12 * n), u8: new Uint8Array(legs, 0, 24 * n) },
    density: new Uint8Array(density),
    flow: {
      n: ne,
      start: new Uint32Array(flow, 0, nv + 1),
      v: new Int8Array(flow, 4 * (nv + 1), 4 * ne),  // sector, vx, vy, vz
      w: new Uint8Array(flow, 4 * (nv + 1) + 4 * ne, ne),
    },
    terrain: terrain ? new Int16Array(terrain) : null,
    water: water ? new Uint8Array(water) : null,
  };
}
