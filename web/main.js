import * as THREE from 'three';
import { OrbitControls } from './vendor/OrbitControls.js';
import { loadLegs, loadRegion } from './data.js';
import { Particles } from './sim.js';
import { terrainVertex, terrainFragment, trailVertex, trailFragment } from './shaders.js';

// Size of the particle textures: W * H particles at most, K points per trail.
const W = 1024, H = 256, K = 16;

const $ = (id) => document.getElementById(id);
const status = (text) => { $('status').textContent = text; };

const settings = {
  particles: 100000,
  speed: 250,
  lifetime: 1,
  trail: 0.2,
  width: 1,
  opacity: 0.7,
  damping: 0.15,
  balance: 0.5,
  exaggeration: 1,
  brightness: 1,
};

// name, min, max, step, unit shown after the value, log scale
const sliders = [
  ['particles', 'Particles', 1000, W * H, 1000, '', true],
  ['speed', 'Speed', 10, 2000, 1, '×', true],
  ['lifetime', 'Lifetime', 1, 30, 0.5, ' s', false],
  ['trail', 'Trail length', 0.1, 3, 0.1, ' s', false],
  ['width', 'Trail width', 0.5, 6, 0.1, ' px', false],
  ['opacity', 'Opacity', 0.05, 1, 0.05, '', false],
  ['damping', 'Dense-zone damping', 0, 1.5, 0.05, '', false],
  ['balance', 'Balance (0 even, 1 as flown)', 0, 1, 0.05, '', false],
  ['exaggeration', 'Vertical exaggeration', 1, 5, 0.1, '×', false],
  ['brightness', 'Relief brightness', 0, 1.5, 0.05, '', false],
];

function buildSliders(onChange) {
  for (const [key, title, min, max, step, unit, log] of sliders) {
    const box = document.createElement('label');
    box.className = 'slider';
    const input = document.createElement('input');
    const out = document.createElement('output');
    input.type = 'range';
    const toPos = (v) => (log ? Math.log(v / min) / Math.log(max / min) * 1000 : v);
    const toVal = (p) => (log ? Math.round(min * (max / min) ** (p / 1000) / step) * step : p);
    input.min = log ? 0 : min; input.max = log ? 1000 : max; input.step = log ? 1 : step;
    input.value = toPos(settings[key]);
    const show = () => { out.textContent = `${+settings[key].toFixed(2)}${unit}`; };
    input.addEventListener('input', () => { settings[key] = Math.min(max, toVal(+input.value)); show(); onChange(key); });
    show();
    box.append(title, out, input);
    $('sliders').append(box);
  }
}

function makeTerrain(data, uniforms) {
  const { meta, terrain, water } = data;
  const t = meta.terrain;
  const heights = new Float32Array(t.w * t.h);
  for (let i = 0; i < heights.length; i++) heights[i] = terrain[i];
  const heightTex = new THREE.DataTexture(heights, t.w, t.h, THREE.RedFormat, THREE.FloatType);
  heightTex.minFilter = heightTex.magFilter = THREE.LinearFilter;
  heightTex.wrapS = heightTex.wrapT = THREE.ClampToEdgeWrapping;
  heightTex.needsUpdate = true;
  let waterTex = null;
  if (water) {
    waterTex = new THREE.DataTexture(water, t.w, t.h, THREE.RedFormat, THREE.UnsignedByteType);
    waterTex.minFilter = waterTex.magFilter = THREE.LinearFilter;
    waterTex.needsUpdate = true;
  }
  // one vertex every `sub` nodes of the raster; node c is at texel centre (c + 0.5) / w
  const sub = 2;
  const gw = Math.floor((t.w - 1) / sub) + 1, gh = Math.floor((t.h - 1) / sub) + 1;
  const uv = new Float32Array(gw * gh * 2);
  for (let r = 0; r < gh; r++) {
    for (let c = 0; c < gw; c++) {
      uv[2 * (r * gw + c)] = (c * sub + 0.5) / t.w;
      uv[2 * (r * gw + c) + 1] = (r * sub + 0.5) / t.h;
    }
  }
  const index = new Uint32Array((gw - 1) * (gh - 1) * 6);
  let k = 0;
  for (let r = 0; r < gh - 1; r++) {
    for (let c = 0; c < gw - 1; c++) {
      const a = r * gw + c, b = a + 1, d = a + gw, e = d + 1;
      index[k++] = a; index[k++] = b; index[k++] = d;
      index[k++] = b; index[k++] = e; index[k++] = d;
    }
  }
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute('aUv', new THREE.BufferAttribute(uv, 2));
  geometry.setIndex(new THREE.BufferAttribute(index, 1));
  const material = new THREE.ShaderMaterial({
    glslVersion: THREE.GLSL3,
    vertexShader: terrainVertex,
    fragmentShader: terrainFragment,
    uniforms: {
      uHeight: { value: heightTex },
      uWater: { value: waterTex },
      uHasWater: { value: !!waterTex },
      uTexel: { value: new THREE.Vector2(1 / t.w, 1 / t.h) },
      uCell: { value: t.cell },
      // extent of the texture, half a texel beyond the first and last nodes
      uHalf: { value: new THREE.Vector2(t.w * t.cell / 2, t.h * t.cell / 2) },
      uExag: uniforms.uExag,
      uBright: uniforms.uBright,
    },
  });
  const mesh = new THREE.Mesh(geometry, material);
  // the raster starts at (-hw, -hh): shift the texture extent accordingly
  mesh.position.set((t.w * t.cell / 2 - t.cell / 2 - meta.hw) / 1000, 0, -(t.h * t.cell / 2 - t.cell / 2 - meta.hh) / 1000);
  mesh.frustumCulled = false;
  return mesh;
}

function makeTrails(data, sim, uniforms) {
  const g = data.meta.grid;
  const hist = new THREE.DataArrayTexture(sim.hist, W, H, K);
  hist.format = THREE.RGBAFormat; hist.type = THREE.FloatType;
  hist.minFilter = hist.magFilter = THREE.NearestFilter;
  hist.needsUpdate = true;
  const attr = new THREE.DataTexture(sim.attr, W, H, THREE.RGBAFormat, THREE.FloatType);
  attr.minFilter = attr.magFilter = THREE.NearestFilter;
  attr.needsUpdate = true;
  const density = new THREE.Data3DTexture(data.density, g.nx, g.ny, g.nz);
  density.format = THREE.RedFormat; density.type = THREE.UnsignedByteType;
  density.minFilter = density.magFilter = THREE.LinearFilter;
  density.unpackAlignment = 1;
  density.needsUpdate = true;
  let densityMax = 1;
  for (let i = 0; i < data.density.length; i++) densityMax = Math.max(densityMax, data.density[i]);

  // a strip of 2 K vertices, drawn once per particle
  const aK = new Float32Array(2 * K), aSide = new Float32Array(2 * K);
  for (let k = 0; k < K; k++) {
    aK[2 * k] = aK[2 * k + 1] = k;
    aSide[2 * k] = -1; aSide[2 * k + 1] = 1;
  }
  const index = new Uint16Array((K - 1) * 6);
  for (let k = 0; k < K - 1; k++) {
    const a = 2 * k;
    index.set([a, a + 1, a + 2, a + 1, a + 3, a + 2], 6 * k);
  }
  const geometry = new THREE.InstancedBufferGeometry();
  geometry.setAttribute('position', new THREE.BufferAttribute(new Float32Array(6 * K), 3));
  geometry.setAttribute('aK', new THREE.BufferAttribute(aK, 1));
  geometry.setAttribute('aSide', new THREE.BufferAttribute(aSide, 1));
  geometry.setIndex(new THREE.BufferAttribute(index, 1));
  const material = new THREE.ShaderMaterial({
    glslVersion: THREE.GLSL3,
    vertexShader: trailVertex,
    fragmentShader: trailFragment,
    uniforms: {
      uHist: { value: hist },
      uAttr: { value: attr },
      uDensity: { value: density },
      uHead: { value: 0 },
      uK: { value: K },
      uW: { value: W },
      uColour: { value: 0 },
      uWidth: { value: settings.width },
      uOpacity: { value: settings.opacity },
      uDamp: { value: settings.damping },
      uViewport: { value: new THREE.Vector2(1, 1) },
      uGridSize: { value: new THREE.Vector3(g.nx * g.cell, g.ny * g.cell, g.nz * g.cell_z) },
      uHalf: { value: new THREE.Vector2(data.meta.hw, data.meta.hh) },
      uZmax: { value: data.meta.zmax },
      uDensityMax: { value: densityMax },
      uExag: uniforms.uExag,
    },
    transparent: true,
    depthWrite: false,
    side: THREE.DoubleSide,
    blending: THREE.CustomBlending,
    blendEquation: THREE.AddEquation,
    blendSrc: THREE.OneFactor,
    blendDst: THREE.OneFactor,
  });
  const mesh = new THREE.Mesh(geometry, material);
  mesh.frustumCulled = false;
  return { mesh, hist, attr, densityMax };
}

// The same ramps as shaders.js, for the legend.
const ramps = {
  1: [[38, 64, 230], [26, 191, 217], [77, 230, 77], [255, 217, 38], [255, 64, 51]],
  2: [[26, 77, 255], [77, 153, 255], [153, 153, 153], [255, 140, 51], [255, 26, 26]],
  3: [[64, 102, 255], [51, 217, 204], [255, 242, 102], [255, 140, 38], [217, 38, 128]],
  4: [[51, 26, 128], [179, 38, 140], [255, 102, 64], [255, 204, 51], [255, 255, 217]],
};

function drawLegend(mode, data, densityMax) {
  const canvas = $('legend'), ctx = canvas.getContext('2d');
  const w = canvas.width, h = canvas.height;
  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = '#8fa1b5';
  ctx.font = '11px system-ui, sans-serif';
  ctx.textBaseline = 'middle';
  if (mode === 0) {
    // compass: the colour of a particle flying towards each direction, north up
    const cx = 32, cy = 32, r = 26;
    for (let i = 0; i < 180; i++) {
      const a = i / 180 * 2 * Math.PI;
      const rgb = [0, 2.0943951, 4.1887902].map((k) => Math.round(255 * (0.5 + 0.5 * Math.cos(a - k))));
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.arc(cx, cy, r, -a - 0.02, -a + 0.02);
      ctx.fillStyle = `rgb(${rgb})`;
      ctx.fill();
    }
    ctx.fillStyle = '#05070a';
    ctx.beginPath(); ctx.arc(cx, cy, 12, 0, 2 * Math.PI); ctx.fill();
    ctx.fillStyle = '#dfe6ee';
    ctx.textAlign = 'center';
    ctx.fillText('N', cx, cy);
    ctx.fillStyle = '#8fa1b5';
    ctx.textAlign = 'left';
    ctx.fillText('direction of flight', 70, 24);
    ctx.fillText('(north at the top)', 70, 40);
    return;
  }
  const stops = ramps[mode];
  const grad = ctx.createLinearGradient(0, 0, w, 0);
  stops.forEach((c, i) => grad.addColorStop(i / (stops.length - 1), `rgb(${c})`));
  ctx.fillStyle = grad;
  ctx.fillRect(0, 8, w, 14);
  const zmax = data.meta.zmax;
  const ticks = {
    1: [[0, '300 m'], [0.5, `${Math.round((300 + zmax - 1000) / 2)} m`], [1, `${zmax - 1000} m`]],
    2: [[0, '−3 m/s'], [0.5, '0'], [1, '+3 m/s']],
    3: [[0, '9 h'], [0.5, '14 h'], [1, '19 h']],
    4: [[0, '0'], [0.5, `${Math.round(2 ** (densityMax / 32) - 1)}`], [1, `${Math.round(2 ** (densityMax / 16) - 1)} flights`]],
  }[mode];
  ctx.fillStyle = '#8fa1b5';
  for (const [t, text] of ticks) {
    ctx.textAlign = t === 0 ? 'left' : t === 1 ? 'right' : 'center';
    ctx.fillText(text, t * w, 34);
  }
  if (mode === 4) { ctx.textAlign = 'left'; ctx.fillText(`per ${data.meta.grid.cell} × ${data.meta.grid.cell_z} m voxel`, 0, 52); }
}

async function main() {
  // any setting can be given in the address: ?region=alpes_nord&particles=20000&speed=100
  const params = new URLSearchParams(location.search);
  for (const key of Object.keys(settings)) {
    if (params.has(key) && Number.isFinite(+params.get(key))) settings[key] = +params.get(key);
  }
  let region = params.get('region');
  if (!region) {
    const list = await (await fetch('data/regions.json')).json();
    region = list[0];
  }
  $('region').textContent = region;
  const data = await loadRegion(`data/${region}`, params.get('source'), status);
  console.info('data loaded');
  const meta = data.meta;
  $('region').textContent = meta.title;

  const canvas = $('scene');
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, powerPreference: 'high-performance' });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  renderer.setClearColor(0x05070a);
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(40, 1, 0.2, 2000);
  camera.position.set(0, 110, meta.hh / 1000 + 95);
  const controls = new OrbitControls(camera, canvas);
  controls.target.set(0, 0, -10);
  controls.maxPolarAngle = Math.PI / 2 - 0.02;
  controls.minDistance = 2;
  controls.maxDistance = 800;
  controls.zoomToCursor = true;
  controls.enableDamping = true;
  controls.screenSpacePanning = false;

  const shared = { uExag: { value: settings.exaggeration }, uBright: { value: settings.brightness } };
  if (data.terrain) scene.add(makeTerrain(data, shared));

  const sim = new Particles(data, W, H, K);
  console.info('simulation ready');
  const trails = makeTrails(data, sim, shared);
  scene.add(trails.mesh);
  const tu = trails.mesh.material.uniforms;

  const apply = () => {
    sim.n = Math.min(settings.particles, W * H);
    sim.speed = settings.speed;
    sim.lifetime = settings.lifetime;
    sim.trail = settings.trail;
    settings.balance = Math.min(1, Math.max(0, settings.balance));
    if (sim.balance !== settings.balance) sim.setBalance(settings.balance);
    trails.mesh.geometry.instanceCount = sim.n;
    tu.uWidth.value = settings.width * renderer.getPixelRatio();
    tu.uOpacity.value = settings.opacity;
    tu.uDamp.value = settings.damping;
    shared.uExag.value = settings.exaggeration;
    shared.uBright.value = settings.brightness;
  };
  buildSliders(apply);
  apply();

  if (params.has('colour')) $('colour').value = params.get('colour');
  // ?view=x,y,z,distance,azimuth,elevation: target in km (east, north, up), distance in km, angles in degrees
  if (params.has('view')) {
    const [x, y, z, d, az, el] = params.get('view').split(',').map(Number);
    const a = az * Math.PI / 180, e = el * Math.PI / 180;
    controls.target.set(x, z, -y);
    camera.position.set(x - d * Math.cos(e) * Math.sin(a), z + d * Math.sin(e), -y + d * Math.cos(e) * Math.cos(a));
  }
  const colour = () => { tu.uColour.value = +$('colour').value; drawLegend(tu.uColour.value, data, trails.densityMax); };
  $('colour').addEventListener('change', colour);
  colour();

  // names: plain elements moved over the canvas
  const labels = data.labels.map((l) => {
    const el = document.createElement('span');
    el.textContent = l.name;
    el.className = l.kind;
    $('labels').append(el);
    return { el, l, v: new THREE.Vector3() };
  });
  $('names').addEventListener('change', (e) => { $('labels').style.display = e.target.checked ? '' : 'none'; });
  // labels.json is sorted by importance: a name is shown when it does not cover one shown before
  const placeLabels = (w, h) => {
    const boxes = [];
    for (const { el, l, v } of labels) {
      v.set(l.x / 1000, (l.z + 150) * shared.uExag.value / 1000, -l.y / 1000).project(camera);
      let visible = v.z > -1 && v.z < 1 && Math.abs(v.x) < 1.05 && Math.abs(v.y) < 1.05;
      const x = (v.x + 1) / 2 * w, y = (1 - v.y) / 2 * h;
      const bw = l.name.length * 3.6 + 6, bh = 16;
      if (visible) visible = !boxes.some((b) => Math.abs(b[0] - x) < b[2] + bw && Math.abs(b[1] - y) < bh);
      el.style.display = visible ? '' : 'none';
      if (visible) {
        boxes.push([x, y, bw]);
        el.style.left = `${x}px`; el.style.top = `${y}px`;
      }
    }
  };

  const resize = () => {
    const w = window.innerWidth, h = window.innerHeight;
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    renderer.getDrawingBufferSize(tu.uViewport.value);
  };
  window.addEventListener('resize', resize);
  resize();

  // the lists of legs already loaded, by source id; ?source=igc chooses the first one shown
  const loadedLegs = new Map([[data.legs.source.id, data.legs]]);
  const describe = (src) => status(`${src.flights.toLocaleString('en')} flights shown `
    + (src.weighted ? `for the ${meta.flights_in_region.toLocaleString('en')} of the region`
      : `(of ${meta.flights_in_region.toLocaleString('en')} in the region)`)
    + `, ${(src.legs / 1e6).toFixed(1)} M legs`);
  const select = $('source');
  for (const src of meta.sources) select.add(new Option(src.title, src.id));
  select.value = data.legs.source.id;
  select.disabled = meta.sources.length < 2;
  select.addEventListener('change', async () => {
    const src = meta.sources.find((s) => s.id === select.value);
    try {
      if (!loadedLegs.has(src.id)) loadedLegs.set(src.id, await loadLegs(`data/${region}`, src, status));
    } catch (err) {
      status(`Error: ${err.message}`);
      return;
    }
    if (select.value !== src.id) return; // another source was chosen meanwhile
    sim.setLegs(loadedLegs.get(src.id));
    describe(src);
  });
  describe(data.legs.source);

  console.info('scene ready');
  let last = performance.now(), frames = 0, since = last, simMs = 0, total = 0;
  const frame = (now) => {
    requestAnimationFrame(frame);
    const dt = Math.min((now - last) / 1000, 0.1);
    last = now;
    controls.update();
    if (!$('pause').checked) {
      const t0 = performance.now();
      sim.step(dt);
      simMs += performance.now() - t0;
      // only the layer written by this step goes to the GPU
      trails.hist.addLayerUpdate(sim.cur);
      trails.hist.needsUpdate = true;
      trails.attr.needsUpdate = true;
      tu.uHead.value = sim.cur;
    }
    renderer.render(scene, camera);
    if (total++ === 0) console.info('first frame drawn');
    placeLabels(window.innerWidth, window.innerHeight);
    frames++;
    if (now - since > 1000) {
      $('stats').textContent = `${Math.round(frames * 1000 / (now - since))} fps, simulation ${(simMs / frames).toFixed(1)} ms/frame`;
      frames = 0; since = now; simMs = 0;
    }
  };
  requestAnimationFrame(frame);
  // for debugging from the console
  window.flyingStream = { sim, settings, camera, controls, renderer, data };
}

main().catch((err) => { status(`Error: ${err.message}`); console.error(err); });
