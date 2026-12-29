# flying_stream

A 3D viewer of a whole corpus of paragliding flights at once: particles with a short life travel along
the flights, the way [windy.com](https://www.windy.com/) draws the wind, but in 3D over the relief,
so that the air corridors and the way they cross show up.

![flying_stream over the northern Alps](doc/stream.gif)

The flights are [Volight](https://github.com/jujumo/volight) files (`.vlt`): a flight is a sequence
of legs, straight segments and thermalling spirals, which is exactly what a particle needs to follow.

Two parts, both run in Docker:

- `prep/`, a Rust tool (`flying-stream-prep`) that prepares the data of one region from the corpus;
- `web/`, a static web page (three.js, WebGL2) served by Caddy.

## Quick start

```sh
make prep            # data/alpes_nord/ from the corpus, about 25 s
make up              # http://<host>:8090, on every network interface
```

`make prep` reads four directories, given by environment variables (defaults in `compose.yaml`,
relative to this repository). The flight corpora come from a third party and are not distributed
here: put their paths in a local `.env` file (git-ignored, read by `docker compose`), for example
`VLT_DIR=/path/to/volight`.

| Variable | Default | Content |
|---|---|---|
| `VLT_DIR` | `../third_party/volight` | third-party Volight flights, `<year>/<id>.vlt` |
| `IGCZ_DIR` | `../third_party/igcz` | the same flights as lossless IGCZ files, `<year>/<id>.igcz` (for the comparison of sources) |
| `DEM_DIR` | `../corpus/raw/copernicus_dem/tiles` | Copernicus DEM tiles (`flying_corpus fetch copernicus_dem`) |
| `OSM_DIR` | `../corpus/formatted/osm/pois` | `lakes.geojson`, `places.geojson`, `peaks.geojson` (`flying_corpus fetch osm`) |

Other regions go in `regions.toml` (`make prep REGION=<name>`); options of the tool go in
`PREP_ARGS`, for example `make prep PREP_ARGS="--max-flights 20000"` (`--help` lists them);
`make prep PREP_ARGS="--exemplars 500,2000,8000"` also writes the exemplars (below).
`PORT` and `BIND` change where `make up` listens. The server has no authentication.

## The viewer

- A particle is born at a random time of a random flight, follows its legs at an accelerated speed,
  and dies after its lifetime or at the end of the flight. In a thermal (spiral legs) it
  climbs straight along the drifting centre: the circles are not drawn.
- **Source**: the legs the particles follow. *Volight* is the whole sample; *IGC fixes* joins the
  original fixes of a smaller sample of flights, decoded from their IGCZ files, by straight legs;
  *Volight, flights of the IGC sample* shows the same flights over the same moments, to see what
  the Volight legs change (the IGC fixes still circle in thermals). The
  first choice of a source downloads its file (about 200 MB for the IGC fixes).
  *Exemplars of every flight* (prototype, with `--exemplars`) shows every flight of the region
  through a few of them: see below.
- **Balance** (exemplars only): how the traffic of a leg, the `w` flights it stands for, is shown.
  A particle is born on a leg with a probability proportional to `duration · w^balance` and is
  drawn `w^(1 − balance)` times heavier (wider and brighter, up to four times each: a trail
  shows 16 times the traffic of a light one at most). 1 puts the
  particles where the flights are, as the full corpus would; 0 spreads them evenly over the
  exemplars, so that the valleys with few flights show, and the busy ones have thick trails.
- **Colour**: heading, altitude, vertical speed, local solar time, number of
  flights in the neighbourhood (flights through the voxel, out of every flight of the region).
- **Settings**: number of particles, speed (flight seconds per second), lifetime, trail length and
  width, opacity, dense-zone damping (weakens the trails where many flights pass: 0 off, 1 opacity
  inversely proportional to the number of flights above 8 per voxel), vertical exaggeration, relief brightness.
- Mouse: left drag turns, right drag pans, wheel zooms towards the pointer.

Every setting can be given in the address, as well as the region, the source, the colour and the view:
`?region=alpes_nord&source=igc&colour=2&particles=50000&speed=100&view=-2,24,1.5,22,20,25`
(`view`: target east, north, up in km from the centre of the region, distance in km, azimuth and
elevation in degrees).

## Data files

`flying-stream-prep` writes `data/<region>/` and `data/regions.json` (the list of regions). The frame
of a region is a stereographic plane tangent at the centre of its bounding box (the projection of
Volight): `x` east and `y` north in metres from the centre, `z` the altitude in metres. Everything is
little-endian.

- `meta.json`: bounding box, origin, half extents `hw`, `hh` and top `zmax` of the scene, number of
  flights and legs, sizes of the grid and of the relief raster, and `sources`: the lists of legs
  (`id`, `title`, `file`, `flights`, `legs`), `legs.bin` first.
- `legs.bin`: 24 bytes per leg: `x, y` (`i32`), `z, dx, dy, dz, dt, turns` (`i16`: start altitude,
  displacement in metres, duration in seconds, quarter turns, positive to the left), `radius` (m),
  `theta` (angle of the glider around the centre at the start of the leg, 1/256 turn from east,
  counter-clockwise), `tod` (local solar time, units of 10 minutes), `flags` (`u8`; bit 0: the leg
  does not continue the previous one). Only the legs inside the scene are kept; RAW elements become
  short segments; the viewer does not use `turns`, `radius` and `theta`. The legs of a random sample of the flights (`--max-flights`, 8000 by default:
  about 90 MB) are written; the grid below uses every flight.
- `legs_igc.bin`, `legs_volight_sample.bin` (only with `--igcz`): same layout, for a random sample
  of the flights of `legs.bin` (`--igc-flights`, 1000 by default). The first one joins the valid
  fixes of the IGC file (decoded from IGCZ, at least `--igc-step` seconds apart, 1 by default) by
  straight legs, keeping only the moments covered by the Volight legs of the flight (no ground, no
  gap); the second one holds the Volight legs of the same flights.
- `legs_ex<cell>.bin`, `legs_ex<cell>x<height>.bin` (only with `--exemplars <cell>[x<height>],…`; sources with `weighted: true` in
  `meta.json`): same layout, but `radius` is the weight of the leg, `round(16 · log2(w))`, `w`
  being the number of flights the leg stands for. See *Exemplars*.
- `density.bin`: one byte per voxel (`(iz * ny + iy) * nx + ix`), `round(16 · log2(1 + flights))`.
- `terrain.bin`: elevation raster, `i16` metres, `w · h` nodes from the south-west corner, row by row.
- `water.bin`: one byte per node of the same raster, 255 inside a lake.
- `labels.json`: names (cities, towns, then the highest summits) with their position in the frame.

## Exemplars (prototype)

A random sample of the flights leaves the places with few flights empty, and most of its legs
repeat each other in the busy corridors. The exemplars are chosen by coverage instead, among every
flight of the region, and stay real stretches of real flights: nothing is averaged.

- Space is cut in bins: `cell` × `cell` horizontally, `200 m · sqrt(cell / 500)` high unless the
  height is given (`--exemplars 200x400,1000x2000`: bins twice as high as wide), 8 sectors of
  heading, and one more class for the thermals and the vertical legs. Opposite directions and
  crossing corridors are never in the same bin.
- In a bin crossed by `N` flights, the `round(sqrt(N) / 2)` flights (1 at least, 32 at most:
  `--exemplar-quota`) with the smallest hash of their name are selected. The hash does not depend
  on the bin size nor on the other flights: the same flights are favoured at every level.
- A flight keeps its legs in the bins where it is selected, the holes shorter than 60 s between
  them, and enough legs around a short run to make it last 240 s (`--exemplar-run`) when the
  flight goes on that long without a hole, so that a trail has somewhere to go. Every occupied bin
  keeps at least one flight.
- A kept leg weighs `w = T / K`: the flight time of every flight in its bin, over the flight time
  kept there. The kept legs of a bin, weighted, last as long as every flight that went through it.
  The weight is smoothed over ± 60 s along the run.

Over the northern Alps (91,818 flights, 39 M legs): 7.2 M legs at 500 m (18 % of the flight
time), 1.9 M at 2 km, 0.5 M at 8 km. The levels are separate sources for now: the viewer does not
switch between them with the distance, and nothing is tiled.

## How it is drawn

The simulation runs on the CPU (`web/sim.js`): every frame it writes the position of each particle
in one layer of a float texture array used as a ring of 16 layers; only that layer is uploaded. A
trail is a ribbon of 16 points read from the ring in the vertex shader (`web/shaders.js`), drawn
once per particle with instancing and additive blending, and hidden behind the relief by the depth
test. A particle that reaches the end of its legs stops there while its trail fades out. The relief is a grid displaced by the elevation texture, shaded from its slope.

About 6 ms of simulation per frame for 150,000 particles on a laptop CPU; the particle textures hold
262,144 particles at most.

## Development

```sh
make test                                   # unit tests of prep (needs the Rust toolchain)
cd prep && cargo run --release -- --help
```

`web/` has no build step; three.js is vendored in `web/vendor/` (MIT licence).
