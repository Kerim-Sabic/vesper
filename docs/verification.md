# Vesper 0.2.2 · Windows x64 preview

Tested 15 December 2026 on one Windows machine using the executable extracted from the ZIP. The acceptance suite passed all 10 scenarios. All 13 Rust tests, 12 adaptive controller tests and 26 detail checks passed. Five window layouts were checked.

## What worked

- Saved call checks verified that bad stored addresses do not stop the listener, ring codes stay private until acceptance, and removed or stale requests cannot be answered. The Rust tests include mismatched room and answering identities and a card replay across different calls.
- Detail tests checked permission, sharpness, expiry and several window sizes using an isolated browser harness. The packaged call also exercised the full transport.

- Loopback and online each ran two Rust processes and two separate Edge contexts. The peers saved each other by agreement. After both Rust processes restarted, the same browser profiles could decline, cancel and answer without another code. A forgotten contact could no longer ring.
- The test injected a failed browser media state. The app then tore down its transport and established a fresh authenticated session. Time to connected was 1206 ms locally and 1177 ms online. The conversation survived. All capture was off until explicit reactivation. 21 normal hangups also passed, including recovery initiated from each role.
- The presenter authorized a sharp snapshot. The receiver decoded a 480×300 crop with no chat attachment. Revocation closed it. The app reacted to simulated receiver congestion. Separate volume controls were tested.
- In a real Edge tab capture the receiver reported **3840 × 2160 · 37 fps · 1.0 Mbps** at one sample, with tab sound playing. The viewer requested a snapshot of 960×600 pixels and revocation dismissed it. Changing to 1080p produced 1920 pixels of width. Closing the tab stopped sharing.
- Two-way simulated Opus voice, cameras, chat, PNG transfer and file verification ran together. File boundary check verified 64 MiB by SHA-256 and rejected one byte over the limit.

## Decoded video

Each entry gives received pixels and frames per second on a moving synthetic screen, sampled six times. The public relay was forced for the final run.

| Source | Path and RTT | Six receiver readings |
|---|---|---|
| online-canvas60 | Direct · 0 ms | 3840×2160 at 19, 3840×2160 at 25, 3840×2160 at 27, 3840×2160 at 28, 3840×2160 at 28, 3840×2160 at 32 |
| loopback-canvas5k | Direct · 0 ms | 5120×2880 at 13, 5120×2880 at 14, 5120×2880 at 16, 5120×2880 at 17, 5120×2880 at 15, 5120×2880 at 17 |
| relay-canvas | Relay · 55 ms | 3840×2160 at 8, 1920×1080 at 20, 1920×1080 at 11, 1920×1080 at 27, 1920×1080 at 28, 1280×720 at 8 |

These short samples can vary with machine load. The browser detail tests ran alongside part of the media suite. These tests do not measure voice quality through physical microphones, gaming latency, a real Wi-Fi handoff, or calls between homes. Raw data include low frame rates. 120 fps is an experimental request. There is no guarantee of sustained 4K60, independent security audit or Discord comparison.

## Reproducing the checks

See the [build and test instructions](../README.md#build-and-test). Use the extracted Windows binary for the acceptance suite. The optional `--internet` run uses two local endpoints and an external relay. The screen samples are synthetic, except for [the Edge test tab](detail.png), which shows generated test content. The email addresses and identities of real callers are not needed for these tests.

## Artifact SHA-256

- Windows ZIP `fe98e10054482ca39f3cf54c5759ee3c5b4106417b2fcacd0898eacad3ad267f`
- Extracted executable `0dfb2610678da974a3dde93d893ece1e51756eb3ee9cff2557665796cb5ccf7f`
