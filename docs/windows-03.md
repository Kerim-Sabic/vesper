# Vesper 0.3 Windows preview checks

Local run on 15 December 2026. Two copies of the extracted x64 app on one Windows PC used independent Edge contexts. The integrated tests use the loopback transport, generated audio and test pictures. No real microphone, camera or private monitor was recorded.

| Check | Observed result |
| --- | --- |
| Native video | NVIDIA NVENC encoded generated motion on D3D11 surfaces. The preview stayed local until confirmation. The viewer decoded 3840×2160 and 2560×1440 over Iroh. Six one-second playback samples measured 60, 60, 60, 59, 61 and 60 fps at 4K and 121, 119, 121, 120, 120 and 119 fps at 1440p. Picking the display again required a new preview. A 3840×2160 generated source also arrived at 1280×720 and 30 fps using CPU resizing and NVIDIA encoding after the GPU scaler failed. Stop closed the viewer. |
| AMD AMF | The display GPU was NVIDIA. A transfer through system memory allowed the integrated AMD encoder to serve 1920×1080 at 60 fps through the full call. The first attempt at 4K averaged 52 fps. In the packaged stress test, six one-second samples averaged 49 fps at 4K and 95 fps at 1440p. Both missed their higher targets. This describes the integrated Radeon on this mixed-GPU PC. |
| Browser sharing | A controlled Edge tab shared sound and 3840×2160 video. A permissioned 960×600 lossless detail snapshot arrived. Retuning changed the received width to 1920. |
| Calls | Two-way Opus, camera video, repeat calls after restart, rejection, cancellation, call recovery with devices off, adaptive quality and snapshot revocation passed. |
| Microphone | Both call senders used live RNNoise worklet tracks. The separate signal tests covered noise, keyboard suppression, calibration, recording, playback, cleanup and comparison with Studio. Steady tonal hum showed little improvement. |
| Saved friends | The queued message persisted in encrypted browser storage through a reload while the other app was offline. It arrived after reconnect. Delivery receipts and reactions persisted. The receiver could search by attachment name. Clearing history during an incoming write kept it empty through a reload. A random receipt token failed, and a removed contact could no longer deliver. |
| Large attachments | A 4,294,967,675-byte transfer crossed the 32-bit boundary with two-way Opus running. An independent readback verified every block. A 71,303,547-byte test file paused while chat continued, survived a forced connection interruption, waited for manual resume and matched an independent SHA-256 after writing. The automated picker selected an origin-private file on disk. Separate transfer checks used 160 MiB, resumed after a disconnect and rejected a deliberately corrupted chunk. |
| Desktop | The native Win32 test added the tray icon, registered all three hotkeys and verified simulated shortcut and tray events. The settings and message screens were checked on small and large windows, in both themes. |
| Installer | The Windows SDK built an MSIX. The checks covered the internal CMS signature, signer, version, all 395 block hashes, update settings, notices and byte-for-byte equality of the ZIP payload with the installed payload in the package. The development certificate is untrusted. No certificate was installed. |

## Package under test

- Local archive `dist/Vesper-0.3.0-Windows-x64.zip` (13,981,650 bytes). SHA-256 `c6b088d0d32a5cade5a0cb306ab5367b5e258dbb40f901c887c05ae456f8aaf6`.
- Windows executable SHA-256 `a8330a5dd929abceb0fcbd8275f0dfbd36f03090ab241ad08795c0ed0d56a3a2`. Rebuilds can differ due to the Windows linker timestamp and identifier. Use the checksums generated with your build.
- The 25 Rust checks include the synthetic hardware and tray tests. A short hardware timing window produced a spurious 127.65 fps sample on a 120 fps source. The test now measures a full six seconds after two seconds of warm-up, counts exact intervals and retains the 2% encoder tolerance. It measured 59.97 and 119.90 fps on NVIDIA and 60.23 fps at 1080p on AMD. The viewer test measures playback separately.
- The transfer stream closes on an incomplete chunk header after 80 seconds. During an ordinary pause, a heartbeat every 20 seconds holds the stream open. A regression test exercises both with shorter timers.
- The `tests/large-call.cjs` file uses a 4 MiB block repeated 1,024 times and a 379-byte tail. The receiver reads the saved file in blocks with Web Crypto and compares each digest with Node's reference. Its full SHA-256 is `0892e9983d19de1db0a9959b59f9f52623816aa75b500476fd00d17ad04c840c`. The test uses a temporary on-disk Edge profile and an automated destination. Elapsed time on loopback does not predict internet speed.

## Reproduce

Use the build instructions in [README](../README.md). The normal acceptance suite runs the chat and large attachment checks in the friends scenario. Run the hardware check separately on an idle machine with NVENC and FFmpeg. The native path test uses a synthetic source and measures six one-second intervals at each resolution after warm-up. It checks mean playback frame rate within 8% of the requested rate. View the numbers in the process output. It cannot assess monitor refresh, perceived latency or physical screen motion.

## Still unverified

- Live desktop duplication, multiple display layouts, scaling with different Windows settings and Intel QSV. Both physical displays on the test PC are 1920×1080.
- Voice quality in real rooms and media quality between households. A software test cannot establish subjective call quality.
- User interaction with the Windows file picker, notification visibility under Windows focus settings, physical hotkeys and manual tray restoration.
- Public installation and a hosted automatic update. The local MSIX uses a temporary developer certificate. A publisher-signed package and matching update descriptor must be hosted together. The portable ZIP is unsigned and receives no automatic updates.
- Conversation storage requires the same Windows identity and browser profile. Sender and receiver must be online together to deliver queued items. Full attachment contents are not archived. Transfer progress is kept in memory and cannot survive closing the app.
