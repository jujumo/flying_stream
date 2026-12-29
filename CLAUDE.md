# CLAUDE.md

flying_stream: 3D viewer of a corpus of Volight flights as particles (README.md).

- `prep/`: Rust, `flying-stream-prep`; modules `frame` (region frame, voxel grid), `legs` (legs of a
  flight in the frame, `legs.bin`), `exemplars` (weighted stretches chosen by coverage,
  `legs_ex<cell>.bin`), `grid` (density), `terrain` (DEM, lakes, names).
  `volight-core` and `igcz` (decoding of the IGCZ files, for the comparison of sources) are git
  dependencies pinned to a revision.
- `web/`: static page, no build step. `sim.js` (CPU simulation, also runs in Node), `shaders.js`,
  `main.js` (scene, settings), `data.js` (file loading), `vendor/` (three.js r170).
- `data/`: output of `prep`, git-ignored. `regions.toml`: the regions.
- Docker only for running: `make prep`, `make up` (port 8090), `make test` (cargo, local).

Conventions: documents, code and comments in English; commit messages in French; no reference to
Claude or Anthropic in commits. The binary layouts in README.md § Data files are the contract between
`prep` and `web`: change both sides and the README together.

Inputs: third-party Volight and IGCZ corpora (paths in the git-ignored `.env`), and the outputs of
`flying_corpus` (DEM tiles, OSM layers): never fetch data from here.
