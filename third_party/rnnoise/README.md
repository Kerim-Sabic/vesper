# RNNoise (WebAssembly)

Vesper's local noise removal runs RNNoise, a recurrent neural network for
speech denoising by Jean-Marc Valin (Mozilla / Xiph.Org).

| | |
|---|---|
| File shipped | `web/rnnoise.wasm` (112,141 bytes), unmodified |
| SHA-256 | `677147b9248aedc0a00de79dc090d1ecead37c08c8bb773a790da16109d2c487` |
| Taken from | npm `@jitsi/rnnoise-wasm` 0.2.1, `dist/rnnoise.wasm` (published 2025-02-03) |
| Package tarball | https://registry.npmjs.org/@jitsi/rnnoise-wasm/-/rnnoise-wasm-0.2.1.tgz |
| Tarball integrity | `sha512-iEj77www43pS2Yq+cfLZb+hFuI7L5ccisBzzPMcOjjLsG4/LAlkD1CY58/8gc84nHdLBGmD/OPIWGnvYnXvB0A==` (computed locally, matches the npm registry) |
| Build repository | https://github.com/jitsi/rnnoise-wasm (git blob `e4c3fd9fe5315cb151ff477bb67eaacc6f29f7a3`, identical to the repository's `dist/rnnoise.wasm`) |
| Library source | https://github.com/xiph/rnnoise (git submodule of the build repository) |
| Model | RNNoise release 0.1 weights, compiled into the binary (per the Jitsi README) |
| Checked | 2026-12-15 |

## Licenses

- RNNoise itself: BSD 3-Clause, `LICENSE-rnnoise.txt` (the `COPYING` file of
  xiph/rnnoise). Redistribution in binary form must reproduce this notice.
- The Jitsi build scripts and packaging: Apache License 2.0,
  `LICENSE-jitsi-rnnoise-wasm.txt` (the `LICENSE` file of the npm package).

Both allow commercial use and redistribution. Keep this folder with any
distribution of Vesper that includes `web/rnnoise.wasm`.

## What Vesper uses

Only the `.wasm` binary. Jitsi's JavaScript loader is not shipped; Vesper
instantiates the module itself in `web/mic-dsp.js` (two small imports: heap
growth and memory copy). The export names in this build are minified; the
mapping in `web/mic-dsp.js` was read from the package's `dist/rnnoise.js`.

Keyboard suppression is Vesper's own code on top of RNNoise's speech estimate
(`web/mic-dsp.js`); it is not a separate model.

## Updating

Replace `web/rnnoise.wasm`, update the hash here and in `tests/mic.cjs`,
recheck the export mapping, and run `node tests/mic.cjs`.
