# Vesper

Talk one-on-one, share a screen with audio, and inspect small text at the presenter's capture resolution. Vesper runs on Windows x64 and uses Microsoft Edge for its window and media controls.

**[Download Vesper 0.3.0 for Windows x64 (ZIP)](https://github.com/Kerim-Sabic/vesper/releases/download/v0.3.0/Vesper-0.3.0-Windows-x64.zip)** · [All releases](https://github.com/Kerim-Sabic/vesper/releases) · [0.3 checks](docs/windows-03.md) · [0.2.2 tests](docs/verification.md)

This branch contains the 0.3 Windows preview. Both people need the same build. Extract the ZIP and run **Vesper.exe**. This portable preview is unsigned. No installer or account is required. Keep invitation codes private.

![Vesper on Windows, showing the invitation and join controls](docs/vesper.png)

## Make a call

1. Both people extract the ZIP and open `Vesper.exe`. Edge supplies the window and media permissions. No account or hosted room setup is needed.
2. Select **Invite a friend**. Send the complete code to the other person. They select **Join with code**. A code is good for one connection and expires after 10 minutes. Keep the host app open.
3. Both click **Turn on mic**. Enable the camera separately. In a quiet room with headphones, try **Studio**. **Clear voice** is the default for speakers and everyday conversation.
4. Select **Share screen**. The adjacent arrow opens the quality settings. To include a tab’s audio, enable the audio option before sharing and select sound in the browser picker. Whole-system sound can echo the other person’s voice.
5. Check the pixel dimensions and fps on the stream. Use **1:1** and drag to read small text. In fullscreen the camera tiles move out of the way. **Send full frame** puts a lossless PNG of the current capture in the chat. Anyone in the call can keep a copy.

## Calling and sharing

- **Call by name.** Set a display name, then select **Add friend** during the first call and send the request. Your friend opens **Accept friend**, checks the displayed key with you and confirms. Next time choose **Friends → Call**. The other window must be open. An incoming call can be answered or declined. Use the person icon on narrow screens. The X next to a contact forgets their address.
- **Recover an interrupted session.** The original callers can reconnect for up to 40 seconds per attempt. The chat stays in the window. Capture stops, so enable devices again after reconnecting. Resume a large transfer in the same windows, or resend a small file. Use the red phone to leave.
- **Inspect a detail.** Select **Allow detail** on your own share. Your friend selects **Detail** and clicks a spot in the shared picture. A snapshot appears separately from chat. It shows the source at the instant of capture and can go stale. It closes on revocation, when the share ends or after two minutes. Permission lasts up to 15 minutes. Screen content can be retained by the recipient.
- **Adjust the sound.** The Settings sliders control voice and share audio independently. Save the settings to keep them. The quality menu includes an experimental 120 fps request. This is a capture target. The decoder measurements show what actually arrives.

![Lossless snapshot from the screen of a second Vesper instance](docs/detail.png)

## Windows 0.3 preview

- **Messages**. Open the speech bubble beside a saved friend to message outside a call, react and search messages and file names. Both apps must be open at the same time to deliver a queued message. Saved conversations stay encrypted on this PC, including pending sends and attachment records. The room shows only the current session. Chats before pairing are temporary. Clear history in the conversation or forget the contact to clear it locally. Clearing your browser profile or resetting your calling key also loses access to history.
- **Files**. Small files up to 64 MiB use the in-memory path. The window caches up to 60 files or 128 MiB. Larger transfers ask the recipient for a location, stream to disk and verify SHA-256 before the browser commits the file. Pause and resume in the same open windows, including after reconnecting. Closing a window loses unfinished transfers. Available disk, browser and filesystem limits apply. Only open files you trust.
- **Voice**. Settings offers local [RNNoise](third_party/rnnoise/README.md) denoising, keyboard suppression, a private microphone test with playback and a guided calibration. Try Clear voice first. Studio bypasses cleanup. Use headphones to prevent feedback.
- **GPU sharing**. Connect and choose a capture engine in Screen quality. The sender needs FFmpeg on PATH with ddagrab and a working NVIDIA NVENC, AMD AMF or Intel QSV encoder. An absolute path to ffmpeg.exe can be set in VESPER_FFMPEG. Check the display preview before confirming. No FFmpeg executable is included. Use browser capture for a window, audio, Detail or a full-frame PNG. 4K60 and 1440p120 are targets, subject to GPU, display, bandwidth and decoder speed.
- **Desktop**. In the native launcher, choose Settings → Minimize to tray and click the tray icon to return. Calls can notify you while the window is hidden. Ctrl + Alt + Shift with M mutes, H hangs up, and V brings the hidden window back. Settings lists the available shortcuts. Closing the window ends the session.

## How it works

- The Windows executable contains a Rust application and the interface in `web/`. Axum serves the embedded assets over loopback. The automatic launcher opens an Edge app window and falls back to the system browser. A window connection keeps the desktop process alive through refreshes. Closing the last window ends the process after a short grace period.
- Rust creates a temporary Iroh endpoint on invite or join. The code contains a public key, a relay address and a random session secret. The two peers authenticate the invitation on a QUIC stream. The app accepts only one peer. There is no public user directory or account identity check.
- The browser captures and encodes audio and video with WebRTC. Rust transports the encrypted media packets over Iroh datagrams. On Windows the bridge offers both loopback and, when available, a same-machine private IPv4 candidate. Only a local browser can select the local media port. No forwarded port is required. Large transfers use a separate ordered stream with a limited acknowledgement window. Rust verifies legacy small attachments. The browser hashes larger transfers incrementally. The optional native capture path sends hardware-encoded H.264 frames independently and uses WebCodecs at the receiver.
- The app requests 48 kHz audio. Clear voice uses echo and noise processing. Studio requests stereo with those processors off. Opus sender ceilings are 128 and 256 kbps respectively. Actual codec rates and channel counts depend on the device, browser and connection.
- The first captured frame lets Vesper read the source bounds before applying a resolution target. The viewer sends decoded dimensions, frame rate and estimated video bitrate back to the presenter. A static screen can produce very few frames. The statistics describe the application layer, excluding tunnel overhead.
- Voice protection considers changes in round-trip time and receiver packet loss and jitter. It reduces the camera and paces files in 16 KiB chunks under pressure. Higher levels reduce screen and shared audio targets too. It increases quality in steps after healthy feedback. **Protect voice** in Screen quality controls this behavior. The [Iroh community service](https://www.iroh.computer/pricing) has rate limits and no uptime guarantee, checked 2026-12-15. Network metadata such as IP addresses may be visible. No paid service is configured.
- The separate opt-in contact listener authenticates the incoming Iroh peer against a local allowlist. Accepting an invitation opens a fresh session. A call retry must match the original remote endpoint and invitation secret. There is no identity directory. Confirm who you are talking to before saving a contact. Contact names, addresses and the Windows DPAPI-protected listener key are stored in the browser profile for this loopback origin. Changing browser profiles or ports or clearing site data can require pairing again. The ZIP contains no user keys.
- The mail endpoint verifies saved peer identities through Iroh. Message bodies and attachment names are stored in IndexedDB using AES-GCM with a storage key derived inside Rust from the Windows-protected contact secret. Each record binds its contact, direction and ID. Contact names, recipients, delivery status and message counts are visible to this profile. Other software running as the same Windows user can potentially access local data. Delivery requires a receipt after the recipient commits a record. There is no server mailbox.
- The portable build is unsigned and has no updater. The MSIX packaging script generates a Windows App Installer feed for signed installations. Development signatures are untrusted and unsuitable for distribution.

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
node tests/transfer.cjs
# Optional 4 GiB call test. TEMP and TMP need at least 7 GiB free.
node tests/large-call.cjs (Resolve-Path dist/Vesper.exe).Path
node tests/mic.cjs
# Hardware tests use generated motion and no desktop capture.
node tests/native-call.cjs (Resolve-Path dist/Vesper.exe).Path
cargo test --release --locked desktop::tests::tray_and_shortcuts -- --ignored --nocapture
.\tests\installer.ps1 -Development
python tests/verify_bundle.py
python tests/file_limit.py (Resolve-Path dist/Vesper.exe).Path
```

Add `--internet` to the acceptance command to exercise public rendezvous and a forced relay path between two local processes. This sends test traffic through an external relay. The default suite keeps the peers on loopback. It does not access your desktop, microphone or camera. The tab test selects an isolated browser tab by a unique title.

The development MSIX test generates a disposable certificate, checks the embedded signature, and does not install it. A production installer needs a trusted signing identity and a stable HTTPS host. Pass -Thumbprint, -TimestampUri and -BaseUri to tests/installer.ps1 instead of -Development. Serve the matching MSIX and .appinstaller at the specified URLs. Use the .appinstaller for automatic updates. See [Microsoft’s update settings](https://learn.microsoft.com/en-us/windows/msix/app-installer/update-settings).

For a manual local run, `cargo run --release --locked` opens the app. Pass `-- --serve` to run the loopback server without opening a window. The default address is `http://127.0.0.1:39719/`. Set `VESPER_PORT` to override the port. Leave `VESPER_TEST_MODE` unset for normal use. Its `loopback` and `relay` settings are test-only.

## Scope and artwork

This preview supports two participants. There are no group rooms or accounts. Real-world voice fidelity and performance across two homes still need a field trial.

Three original room covers were generated with the built-in imagegen tool using the image-direction guide. [The Lookout](web/lookout.png) is the default because its muted foreground preserves the contrast of the controls. [In Orbit](web/orbit.png) and [Sundown](web/sundown.png) are alternative backdrops. The native files are 1672 × 941. The screenshots above show the running app with synthetic test content.
