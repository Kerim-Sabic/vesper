# Vesper

Talk one-on-one, share a screen with audio, and inspect small text at the presenter's capture resolution. Vesper runs on Windows x64 and uses Microsoft Edge for its window and media controls.

**[Download Vesper for Windows (ZIP)](https://github.com/Kerim-Sabic/vesper/releases/download/v0.2.2/Vesper-0.2.2-Windows-x64.zip)** · [All releases](https://github.com/Kerim-Sabic/vesper/releases) · [Test results](docs/verification.md)

Both people need the same build. Extract the ZIP and run **Vesper.exe**. This portable preview is unsigned. No installer or account is required. Keep invitation codes private.

![Vesper on Windows, showing the invitation and join controls](docs/vesper.png)

## Make a call

1. Both people extract the ZIP and open `Vesper.exe`. Edge supplies the window and media permissions. No account or hosted room setup is needed.
2. Select **Invite a friend**. Send the complete code to the other person. They select **Join with code**. A code is good for one connection and expires after 10 minutes. Keep the host app open.
3. Both click **Turn on mic**. Enable the camera separately. In a quiet room with headphones, try **Studio**. **Clear voice** is the default for speakers and everyday conversation.
4. Select **Share screen**. The adjacent arrow opens the quality settings. To include a tab’s audio, enable the audio option before sharing and select sound in the browser picker. Whole-system sound can echo the other person’s voice.
5. Check the pixel dimensions and fps on the stream. Use **1:1** and drag to read small text. In fullscreen the camera tiles move out of the way. **Send full frame** puts a lossless PNG of the current capture in the chat. Anyone in the call can keep a copy.

## Calling and sharing

- **Call by name.** Set a display name, then select **Add friend** during the first call and send the request. Your friend opens **Accept friend**, checks the displayed key with you and confirms. Next time choose **Friends → Call**. The other window must be open. An incoming call can be answered or declined. Use the person icon on narrow screens. The X next to a contact forgets their address.
- **Recover an interrupted session.** The original callers can reconnect for up to 40 seconds per attempt. The chat stays in the window. Capture stops, so enable devices again after reconnecting. Restart interrupted files. Use the red phone to leave.
- **Inspect a detail.** Select **Allow detail** on your own share. Your friend selects **Detail** and clicks a spot in the shared picture. A snapshot appears separately from chat. It shows the source at the instant of capture and can go stale. It closes on revocation, when the share ends or after two minutes. Permission lasts up to 15 minutes. Screen content can be retained by the recipient.
- **Adjust the sound.** The Settings sliders control voice and share audio independently. Save the settings to keep them. The quality menu includes an experimental 120 fps request. This is a capture target. The decoder measurements show what actually arrives.

![Lossless snapshot from the screen of a second Vesper instance](docs/detail.png)

Chat and files are temporary. The window retains up to 240 recent messages and caches up to 60 attachments or 128 MiB of file data. Each file can be up to 64 MiB. Starting a new session or closing the window clears the previous conversation. A verified digest checks transfer integrity. Only open files you trust.

## How it works

- The Windows executable contains a Rust application and the interface in `web/`. Axum serves the embedded assets over loopback. The automatic launcher opens an Edge app window and falls back to the system browser. A window connection keeps the desktop process alive through refreshes. Closing the last window ends the process after a short grace period.
- Rust creates a temporary Iroh endpoint on invite or join. The code contains a public key, a relay address and a random session secret. The two peers authenticate the invitation on a QUIC stream. The app accepts only one peer. There is no public user directory or account identity check.
- The browser captures and encodes audio and video with WebRTC. Rust transports the encrypted media packets over Iroh datagrams. On Windows the bridge offers both loopback and, when available, a same-machine private IPv4 candidate. Only a local browser can select the local media port. No forwarded port is required. A separate stream handles each file. The receiving Rust process verifies SHA-256 before making bytes available to the window.
- The app requests 48 kHz audio. Clear voice uses echo and noise processing. Studio requests stereo with those processors off. Opus sender ceilings are 128 and 256 kbps respectively. Actual codec rates and channel counts depend on the device, browser and connection.
- The first captured frame lets Vesper read the source bounds before applying a resolution target. The viewer sends decoded dimensions, frame rate and estimated video bitrate back to the presenter. A static screen can produce very few frames. The statistics describe the application layer, excluding tunnel overhead.
- Voice protection considers changes in round-trip time and receiver packet loss and jitter. It reduces the camera and paces files in 16 KiB chunks under pressure. Higher levels reduce screen and shared audio targets too. It increases quality in steps after healthy feedback. **Protect voice** in Screen quality controls this behavior. The [Iroh community service](https://www.iroh.computer/pricing) has rate limits and no uptime guarantee, checked 2026-12-15. Network metadata such as IP addresses may be visible. No paid service is configured.
- The separate opt-in contact listener authenticates the incoming Iroh peer against a local allowlist. Accepting an invitation opens a fresh session. A call retry must match the original remote endpoint and invitation secret. There is no identity directory. Confirm who you are talking to before saving a contact. Contact names, addresses and the Windows DPAPI-protected listener key are stored in the browser profile for this loopback origin. Changing browser profiles or ports or clearing site data can require pairing again. The ZIP contains no user keys.
- The portable executable uses Edge for capture, codecs and rendering. There is no separate native Windows capture engine or guarantee of hardware encoding, 4K60 or 120 fps. The app is unsigned and has no automatic updates.

## Build and test

Run from this folder with Rust stable MSVC and the Windows SDK. The resource compiler supplies the Windows icon. Node and Python are only needed for development, packaging and tests. The browser checks use Playwright Core and Edge. The Python checks use Python 3.11+ with websockets 16.0.

```powershell
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$HOME=/local" + [char]31 + "--remap-path-prefix=$PWD=/project"
cargo build --release --locked
cargo fmt --all --check
cargo test --release --locked
cargo clippy --release --locked --all-targets -- -D warnings
npm ci --ignore-scripts
python tests/package.py
node tests/acceptance.cjs dist/Vesper.exe
python tests/recovery.py dist/Vesper.exe
python tests/contacts.py dist/Vesper.exe
node tests/reset-key.cjs dist/Vesper.exe
node tests/lens.cjs
python tests/file_limit.py (Resolve-Path dist/Vesper.exe).Path
```

Add `--internet` to the acceptance command to exercise public rendezvous and a forced relay path between two local processes. This sends test traffic through an external relay. The default suite keeps the peers on loopback. It does not access your desktop, microphone or camera. The tab test selects an isolated browser tab by a unique title.

For a manual local run, `cargo run --release --locked` opens the app. Pass `-- --serve` to run the loopback server without opening a window. The default address is `http://127.0.0.1:39719/`. Set `VESPER_PORT` to override the port. Leave `VESPER_TEST_MODE` unset for normal use. Its `loopback` and `relay` settings are test-only.

## Scope and artwork

This preview supports two participants. There are no group rooms, accounts or message archives. Real-world voice fidelity and performance across two homes still need a field trial.

Three original room covers were generated with the built-in imagegen tool using the image-direction guide. [The Lookout](web/lookout.png) is the default because its muted foreground preserves the contrast of the controls. [In Orbit](web/orbit.png) and [Sundown](web/sundown.png) are alternative backdrops. The native files are 1672 × 941. The screenshots above show the running app with synthetic test content.
