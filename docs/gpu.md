# Native GPU screen sharing (Hello, 2026-12-15)

Path: FFmpeg `ddagrab` (Desktop Duplication, D3D11 surfaces) → hardware H.264
(`h264_nvenc` / `h264_amf` / `h264_qsv`) → Annex B access units → one QUIC
`open_bi` stream per frame → viewer `web/gpu.js` → WebCodecs `VideoDecoder`
(hardware preferred, low latency) → `MediaStreamTrackGenerator` video track.

## Files
- `src/gpu.rs`: `run(c, commands, out, pace)`, probe, plan, FFmpeg args, splitter, sender, unit tests.
- `web/gpu.js`: `createGPU({send,notify,media,prefs,refresh})` → `{start(),stop(),close(),status(m),receive(buf),get local(),get remote(),get stats()}`.
- `web/gpu.css`: display picker and preview, uses the app's dialog styles.
- `tests/gpu/frames.rs`, `tests/gpu/lib.rs`, `tests/gpu/check.Cargo.toml`, `tests/gpu.cjs`.

## Protocol
Local browser → Rust (`{type:"gpu",...}`): `op:"probe"` | `op:"preview"` with `engine, monitor, resolution, rate`
| `op:"confirm"` with `session` | `op:"stop"`. Nothing reaches the peer before `confirm`.
Rust → local: JSON `kind` = `probe | preview | live | stats | note | stopped | error`, plus binary
preview frames (flag 4) that must also go to `gpu.receive`.
Frame: `[255,254]`, version 1, flags (1 key, 2 end, 4 preview), seq u32, micros u64, width u16,
height u16, fps u8, pace level u8, session u16, then the access unit. ≤ 8 MiB. End = header only.

## Limits and policy
- FFmpeg: the user's own install, never bundled. `VESPER_FFMPEG` (absolute, named ffmpeg.exe) or absolute PATH dirs only.
- H.264 level 5.2 caps: ≤ 36,864 macroblocks per frame (4096×2304), ≤ 2,073,600 per second: 4K at most 64 fps, 1440p at most 143 fps. Frame rate also capped at the monitor's refresh rate.
- The probe tests three encoded frames and a keyframe through the same splitter as a live call. A failed direct probe gets a second attempt passing the D3D11 frames through system memory to the requested vendor's adapter. This lets a PC with the display on NVIDIA use an integrated AMD encoder. The new route appears in the preview and may cost throughput.
- No B-frames (no reordering), IDR every second, CBR at 0.08 bit/pixel (4–80 Mbps), scaled 100/80/50/25 % by the pace level at the moment of preview.
- A confirmed capture is never re-opened: no live restarts. Pace level 3 while live sends only the IDR frames (1 fps); lower levels rely on drop-to-IDR backpressure. A change in display topology, position, size (scale) or refresh rate stops the share (`stopped`, `reason:"displays"`, with a message); the person must preview and confirm again.
- On this machine, setting the AMF group of pictures alone produced only one IDR in 125 frames at 60 fps. Explicit forced IDRs with repeated headers produced three. They let the viewer start after consent or recover after a missed picture. A late frame from a stopped session cannot restart the viewer.
- Backpressure: 4 frames queued from the encoder, 4 in flight to the peer. When full, frames are dropped until the next IDR. Viewer reorders up to 12 frames / 80 ms, then resumes at the next IDR. Decoder backlog over 100 ms skips to the next IDR.
- Scaling below native uses `scale_d3d11` or `scale_qsv` first. If the scaler fails within the first four seconds of a preview and the display setup is unchanged, Vesper retries once with CPU resizing and hardware encoding at the selected dimensions. The new picture must appear before sharing can be confirmed. A generated 4K source exercised this fallback at 1280×720 and 30 fps on NVIDIA.
- `VESPER_GPU_TEST=1` makes every share synthetic (`testsrc2`, generated at the target size or 3840×2160 when `testScale` is set, read with `-readrate 1 -readrate_initial_burst 0 -readrate_catchup 1`); without it a `test` request is refused. Probes encode 3 synthetic frames from GPU surfaces; nothing captures the desktop.
- Telemetry: `gpu.received` → `{width,height,fps,mbps,codec}` over the last second of the friend's share, or null; `gpu.stats` → sender stats from Rust plus receiver counters.
- Teardown: `run` returns when commands close or the connection closes; FFmpeg is `kill_on_drop`; an end frame is sent if live. Viewer closes the track on the end frame or after 6 s without frames.

## Check the native path locally

Run from the repository root in PowerShell after packaging. The two-instance
test exercises preview consent, NVENC, the Iroh transport, the WebCodecs
decoder and the live viewer. All source frames are generated test patterns.

~~~powershell
node tests/native-call.cjs (Resolve-Path dist/Vesper.exe).Path
# Optional on compatible machines. The vendor checks start at 1080p60.
node tests/native-call.cjs (Resolve-Path dist/Vesper.exe).Path amd
node tests/native-call.cjs (Resolve-Path dist/Vesper.exe).Path intel
# Add --targets to run the higher-rate checks for the chosen encoder.
cargo test --release --locked gpu::tests::synthetic_hardware_encode -- --ignored --nocapture
~~~

The additional decoder harness can replay dropped and reordered frames.

~~~powershell
New-Item -ItemType Directory -Force checks/gpu | Out-Null
Copy-Item tests/gpu/*.rs checks/gpu/
Copy-Item tests/gpu/check.Cargo.toml checks/gpu/Cargo.toml
Copy-Item Cargo.lock checks/gpu/
cargo run --manifest-path checks/gpu/Cargo.toml --release --offline -- nvidia 3840x2160 60 3 checks/4k60.bin
cargo run --manifest-path checks/gpu/Cargo.toml --release --offline -- nvidia 2560x1440 120 3 checks/1440p120.bin
node tests/gpu.cjs checks/4k60.bin checks/1440p120.bin
~~~
