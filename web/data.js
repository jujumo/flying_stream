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

// One list of legs (an entry of `meta.sources`): 24 bytes per leg, read through three views of
// the same buffer; for leg i:
// x = i32[6i], y = i32[6i+1]; z, dx, dy, dz, dt, turns = i16[12i+4 … 12i+9];
// radius, theta, tod, flags = u8[24i+20 … 24i+23]
export async function loadLegs(base, source, onStatus) {
  let loaded = 0;
  const buf = await bytes(`${base}/${source.file}`, (n) => {
    loaded += n;
    onStatus(`Loading ${source.title}… ${(loaded / 1e6).toFixed(0)} MB`);
  });
  const n = Math.floor(buf.byteLength / 24);
  return { n, source, i32: new Int32Array(buf, 0, 6 * n), i16: new Int16Array(buf, 0, 12 * n), u8: new Uint8Array(buf, 0, 24 * n) };
}

// `sourceId` chooses the list of legs shown first (default: the first of `meta.sources`).
export async function loadRegion(base, sourceId, onStatus) {
  const meta = await (await fetch(`${base}/meta.json`)).json();
  meta.sources ??= [{ id: 'volight', title: 'Volight', file: 'legs.bin', flights: meta.flights, legs: meta.legs }];
  const source = meta.sources.find((s) => s.id === sourceId) ?? meta.sources[0];
  let loaded = 0;
  const progress = (n) => { loaded += n; onStatus(`Loading… ${(loaded / 1e6).toFixed(0)} MB`); };
  const get = (name) => bytes(`${base}/${name}`, progress);
  const none = Promise.resolve(null);
  const [legs, density, terrain, water, labels] = await Promise.all([
    loadLegs(base, source, onStatus), get('density.bin'),
    meta.terrain ? get('terrain.bin') : none,
    meta.terrain && meta.terrain.water ? get('water.bin') : none,
    meta.labels ? fetch(`${base}/labels.json`).then((r) => r.json()) : Promise.resolve([]),
  ]);
  return {
    meta,
    labels,
    legs,
    density: new Uint8Array(density),
    terrain: terrain ? new Int16Array(terrain) : null,
    water: water ? new Uint8Array(water) : null,
  };
}
