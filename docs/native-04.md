# Native Windows preview checks · 15 December 2026

The original report concerned just one person hearing a persistent beep after joining a 0.3 call. The exact cause on that computer remains unknown. This build removes browser launch, browser media devices and the old call-tone generator from the runtime. An optional local notification WAV has a six-second limit and no repeat flag. The call starts with capture off. No incoming audio is played through the ringtone path.

## What ran

- Version 0.4.2 embeds Dusk, a two-second ElevenLabs chime. Tests check silent edges, headroom, saved preferences and the incoming call lifecycle. The two-instance check suppresses speaker playback. Windows playback and early cancellation were tested with silence.

- Version 0.4.1 adds a regression test for pressing Cancel just after the final checksum is queued. The test reproduced a false cancellation on 0.4.0. The sender now shows **Sent · Waiting for verification** until the receiver confirms success or failure. Earlier cancellation remains covered by the mid-transfer test.

- The Rust integration suite connects two Iroh endpoints. Besides loopback, two explicit network tests use the production network settings and a relay-only route. With generated audio and 1280 × 720 video, each side received 200 of 200 Opus frames in the release-candidate network runs. The largest RMS in the measured quiet section was zero in both directions. These are samples decoded in memory, not a recording of loudspeakers.
- Tests also cover a mistyped or incomplete code, a declined knock, a saved caller’s authenticated identity, an unknown caller, encrypted profile round trip, video bounds and a 3840 × 2160 still. Streaming 4K frame rate is unmeasured.
- The native audio suite exercises packet loss, jitter, quiet input, noise reduction, sample rates, sequence handling and malformed packets. The video suite covers device-independent conversions, sizing and lifetime rules. No personal display, camera or microphone footage was taken.
- Two separate instances of the packaged Windows app connected over loopback. They exchanged generated Opus packets, moving test cards, acknowledged chat and a 4,194,695-byte file. The sender and receiver SHA-256 were both `fceec6949155e36b8749801bb1be50d713a967b9b95f74813dd276f1bf48121d`. Screens were checked in both themes at large and compact sizes, including the invitation and floating viewport. The gradient is a synthetic test pattern.
- Additional file-transfer tests use real QUIC streams, a non-overwrite check, sender and receiver pause, mid-transfer cancellation, reconnect and a deliberately corrupted partial. Interruptions are injected from the partial file’s actual size. Using a throttled UI progress notification let fast transfers finish before cancellation.
- A connection shutdown regression was found during this work. The runtime now drains the endpoint when a call is cancelled or declined. Tests require the other peer to leave promptly.

The release run passed 14 native application checks, 3 transfer integration tests, 12 audio checks, 14 video checks and 4 file unit tests. The default Windows speaker device opened and closed with silent output, no microphone activation and no device error. An ordinary launch in a fresh profile opened one responsive Vesper window with zero child processes and exited with code 0. The tray shortcut test was excluded. The lobby screenshot shows the app with its existing generated room illustration.

Display capture has known limits. A separately composited hardware pointer may be absent, HDR formats are unsupported and portrait rotation is unverified. Use headphones because this native build has no acoustic echo cancellation.

## Reproduce

Use the build script described in the [README](../README.md) and run these extra checks from the repository as needed. The internet tests contact Iroh relays and use only generated signals.

```powershell
cargo test --locked --release --bin vesper two_way -- --include-ignored --test-threads=1 --nocapture
.\tests\native-check.ps1 -Exe .\dist\native-0.4.2\Vesper-0.4.2-Windows-x64.exe
```

The diagnostic switch uses isolated state and local peers. Its screenshots, fixture and output are written to a fresh check directory. It never opens audio devices or capture sources. A real test still needs two Windows PCs on different connections, real headsets and a moving screen. Test quiet pauses, double-talk, microphone switching, window minimization and long calls. Check Windows media features on each PC before troubleshooting camera access.
