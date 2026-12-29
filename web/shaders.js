// GLSL of the relief and of the particle trails. Frame coordinates are metres (x east, y north,
// z up); the scene is in kilometres, y up: scene = (x, z * exaggeration, -y) / 1000.

export const palettes = /* glsl */`
vec3 ramp5(float t, vec3 a, vec3 b, vec3 c, vec3 d, vec3 e) {
  t = clamp(t, 0.0, 1.0) * 4.0;
  if (t < 1.0) return mix(a, b, t);
  if (t < 2.0) return mix(b, c, t - 1.0);
  if (t < 3.0) return mix(c, d, t - 2.0);
  return mix(d, e, t - 3.0);
}
// cyclic: east red, north yellow-green, west cyan, south violet
vec3 headingColour(float a) {
  vec3 k = vec3(0.0, 2.0943951, 4.1887902);
  return 0.5 + 0.5 * cos(a - k);
}
vec3 altitudeColour(float t) {
  return ramp5(t, vec3(0.15, 0.25, 0.9), vec3(0.1, 0.75, 0.85), vec3(0.3, 0.9, 0.3), vec3(1.0, 0.85, 0.15), vec3(1.0, 0.25, 0.2));
}
// sink blue, level grey, climb red
vec3 climbColour(float t) {
  return ramp5(t, vec3(0.1, 0.3, 1.0), vec3(0.3, 0.6, 1.0), vec3(0.6, 0.6, 0.6), vec3(1.0, 0.55, 0.2), vec3(1.0, 0.1, 0.1));
}
vec3 timeColour(float t) {
  return ramp5(t, vec3(0.25, 0.4, 1.0), vec3(0.2, 0.85, 0.8), vec3(1.0, 0.95, 0.4), vec3(1.0, 0.55, 0.15), vec3(0.85, 0.15, 0.5));
}
vec3 densityColour(float t) {
  return ramp5(t, vec3(0.2, 0.1, 0.5), vec3(0.7, 0.15, 0.55), vec3(1.0, 0.4, 0.25), vec3(1.0, 0.8, 0.2), vec3(1.0, 1.0, 0.85));
}
`;

export const terrainVertex = /* glsl */`
uniform sampler2D uHeight;
uniform float uExag;
uniform vec2 uHalf;
in vec2 aUv;
out vec2 vUv;
out float vH;
void main() {
  vUv = aUv;
  vH = texture(uHeight, aUv).r;
  vec2 xy = (aUv * 2.0 - 1.0) * uHalf;
  gl_Position = projectionMatrix * modelViewMatrix * vec4(xy.x * 0.001, vH * uExag * 0.001, -xy.y * 0.001, 1.0);
}
`;

export const terrainFragment = /* glsl */`
precision highp float;
uniform sampler2D uHeight;
uniform sampler2D uWater;
uniform bool uHasWater;
uniform vec2 uTexel;
uniform float uCell;
uniform float uExag;
uniform float uBright;
in vec2 vUv;
in float vH;
out vec4 outColour;
${palettes}
void main() {
  float e = texture(uHeight, vUv + vec2(uTexel.x, 0.0)).r - texture(uHeight, vUv - vec2(uTexel.x, 0.0)).r;
  float n = texture(uHeight, vUv + vec2(0.0, uTexel.y)).r - texture(uHeight, vUv - vec2(0.0, uTexel.y)).r;
  // normal in the frame (x east, y north, z up), with the same exaggeration as the mesh
  vec3 normal = normalize(vec3(-e * uExag, -n * uExag, 2.0 * uCell));
  float shade = clamp(dot(normal, normalize(vec3(-0.6, 0.6, 0.55))), 0.0, 1.0);
  shade = 0.25 + 0.95 * shade;
  vec3 c = ramp5(vH / 4000.0, vec3(0.20, 0.30, 0.20), vec3(0.34, 0.38, 0.24), vec3(0.42, 0.38, 0.32),
                 vec3(0.55, 0.55, 0.56), vec3(0.95, 0.96, 1.0));
  // a faint contour every 500 m
  float line = abs(fract(vH / 500.0 + 0.5) - 0.5) / max(fwidth(vH / 500.0), 1e-6);
  c *= 0.85 + 0.15 * clamp(line, 0.0, 1.0);
  c *= shade;
  if (uHasWater && texture(uWater, vUv).r > 0.5) c = vec3(0.10, 0.22, 0.38);
  outColour = vec4(c * uBright, 1.0);
}
`;

export const trailVertex = /* glsl */`
precision highp float;
precision highp int;
precision highp sampler2DArray;
precision highp sampler3D;
uniform sampler2DArray uHist;
uniform sampler2D uAttr;
uniform sampler3D uDensity;
uniform int uHead;
uniform int uK;
uniform int uW;
uniform int uColour;
uniform float uExag;
uniform float uWidth;
uniform float uOpacity;
uniform float uDamp;
uniform vec2 uViewport;
uniform vec3 uGridSize;
uniform vec2 uHalf;
uniform float uZmax;
uniform float uDensityMax;
in float aK;
in float aSide;
out vec4 vColour;
${palettes}

vec4 sampleAt(ivec2 tc, int k) {
  return texelFetch(uHist, ivec3(tc, (uHead - k + uK) % uK), 0);
}
vec4 project(vec3 p) {
  return projectionMatrix * modelViewMatrix * vec4(p.x * 0.001, p.z * uExag * 0.001, -p.y * 0.001, 1.0);
}

void main() {
  ivec2 tc = ivec2(gl_InstanceID % uW, gl_InstanceID / uW);
  // ticks + 64 · mass code; the mass (flights a particle stands for, beyond those shown by the
  // number of particles) is 2^(code / 16)
  float packed = texelFetch(uHist, ivec3(tc, uHead), 0).w + 0.5;
  float code = floor(packed / 64.0);
  int ticks = int(packed - 64.0 * code);
  float mass = exp2(code / 16.0);
  // a heavy trail is wider and brighter, up to four times each
  float wide = min(4.0, sqrt(mass));
  // the points older than the birth of the particle collapse on its first point
  int k = min(int(aK + 0.5), ticks);
  int kn = k < ticks ? k + 1 : k - 1;
  vec3 p = sampleAt(tc, k).xyz;
  vec4 c0 = project(p);
  vec4 attr = texelFetch(uAttr, tc, 0);
  float alpha = 0.0;
  if (ticks > 0 && c0.w > 0.0) {
    vec4 c1 = project(sampleAt(tc, kn).xyz);
    vec2 d = (c1.xy / c1.w - c0.xy / c0.w) * uViewport;
    if (kn < k) d = -d;
    float len = length(d);
    if (c1.w > 0.0 && len > 1e-4) {
      vec2 normal = vec2(-d.y, d.x) / len;
      float t = aK / float(uK - 1);
      c0.xy += normal * aSide * uWidth * wide * (1.0 - 0.6 * t) / uViewport * c0.w;
      float life = attr.w;
      alpha = uOpacity * pow(1.0 - t, 1.5) * smoothstep(0.0, 0.1, life) * (1.0 - smoothstep(0.8, 1.0, life));
      alpha *= min(4.0, mass / wide);
    }
  }
  vec3 colour;
  if (uColour == 0) colour = headingColour(attr.z);
  else if (uColour == 1) colour = altitudeColour((p.z - 300.0) / (uZmax - 1300.0));
  else if (uColour == 2) colour = climbColour(attr.x / 6.0 + 0.5);
  else if (uColour == 3) colour = timeColour((attr.y - 9.0) / 10.0);
  else {
    vec3 uvw = vec3((p.xy + uHalf) / uGridSize.xy, p.z / uGridSize.z);
    colour = densityColour(texture(uDensity, uvw).r * 255.0 / uDensityMax);
  }
  if (uDamp > 0.0) {
    // dense zones saturate: weaken the trail with the number of flights through the voxel
    // (the density texture holds 16·log2(1 + flights)); 8 flights or fewer are left as they are
    vec3 uvw = vec3((p.xy + uHalf) / uGridSize.xy, p.z / uGridSize.z);
    float flights = exp2(texture(uDensity, uvw).r * 255.0 / 16.0) - 1.0;
    alpha *= pow(min(1.0, 9.0 / (1.0 + flights)), uDamp);
  }
  vColour = vec4(colour, alpha);
  gl_Position = c0;
}
`;

export const trailFragment = /* glsl */`
precision highp float;
in vec4 vColour;
out vec4 outColour;
void main() {
  outColour = vec4(vColour.rgb * vColour.a, vColour.a);
}
`;
