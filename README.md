# Vesper for Windows

[**Download Vesper 0.4.2 · Windows x64 EXE**](https://github.com/Kerim-Sabic/vesper/releases/download/v0.4.2/Vesper-0.4.2-Windows-x64.exe) · [ZIP](https://github.com/Kerim-Sabic/vesper/releases/download/v0.4.2/Vesper-0.4.2-Windows-x64.zip) · [Checksums](https://github.com/Kerim-Sabic/vesper/releases/download/v0.4.2/SHA256SUMS.txt)

One-to-one voice, video, screen sharing, messages and files in a portable Rust app. Both people need **0.4.2**. This native preview opens a Windows window directly. It has no Edge, WebView or FFmpeg requirement. The EXE is unsigned.

![Vesper's native Windows lobby](docs/native-lobby.png)

## Start a call

1. Close the previous version, including its browser window. Open the EXE on both computers. No account or installer is required.
2. Click your name at the bottom left. Choose your display name, mic and speakers. Use **Test microphone** to record four seconds and listen back locally. Headphones help prevent echoes.
3. One person clicks **Invite a friend → Copy code**. Send the code privately and keep Vesper open. The code expires after ten minutes or one connection.
4. Your friend selects **Join with code → Paste code → Request to join**. You can also paste an invite directly on the home screen. The host sees a request and selects **Accept**.
5. **Both people click Turn mic on.** A call starts muted. If only one person hears audio, check that person’s listening control, the other person’s mic level, Windows sound mixer and the selected devices.
6. Choose **Add friend** during a call, then accept on the other side to use **Friends** next time. Both apps need to be open for an incoming call. The native build has a separate Windows profile. Contacts from the browser version need a fresh invitation.

## While connected

- Choose a camera or display, check the local preview, then confirm. You can send one visual source at a time. Only the microphone carries sound. Select up to 2160p in settings. The actual resolution depends on your display and frame delivery depends on hardware and bandwidth.
- Float incoming video above other windows. Choose picture-in-picture, side-by-side or focus from the layout button. Esc exits fullscreen.
- **Chat → Send file** starts a consent-based transfer. Save to a new filename. Transfers stream to disk and verify SHA-256. After an interrupted transfer, send the same file and choose the same destination to resume. Changed partial content causes a fresh transfer. Search messages and attachment entries in Chat. Right-click a message for reactions.
- The tray icon restores the app. When available, Ctrl + Alt + Shift with M toggles mute, H hangs up, and V shows the app.
- Incoming calls play **Dusk**, a two-second chime generated with ElevenLabs and embedded in the EXE. It plays once and stops on answer or dismissal. In **Audio & profile → Incoming call sound**, select **Preview**, **Silent**, or **Choose WAV** for your own 16-bit PCM file. Existing custom sounds are preserved. Profiles without a custom WAV start with Dusk in this version. No ElevenLabs account or network request is needed for playback.

## Scope of this preview

Vesper uses WASAPI, 48 kHz mono Opus, local speech noise reduction and bounded audio buffering. Video uses Windows desktop duplication or Media Foundation with independent JPEG frames. Sustained 4K60 and 120 fps remain unverified. The 0.3 browser build's shared computer audio, detail snapshots, simultaneous camera and screen, live call recovery and offline inbox have not been ported. Restart a dropped call from Friends or use a new code.

The host approves each incoming connection. Invite codes are bearer secrets. Anyone who has a code can request entry and choose a display name. Confirm unexpected requests separately. Iroh can use a direct route or a public relay. A direct connection can reveal your IP address to the other participant. The native profile in `%LOCALAPPDATA%\Vesper\native-4.dat` uses Windows DPAPI for settings, the calling key, contacts and up to 400 recent messages per saved friend. Downloaded files and partial downloads live where you choose to save them. Nothing imports your old browser storage.

Windows x64 needs working graphics drivers, the Windows audio stack and Media Foundation. Windows editions that omit media components may need those Windows features installed. See [native verification](docs/native-04.md), [third-party notices](third_party/Windows-notices.txt) and [previous releases](https://github.com/Kerim-Sabic/vesper/releases).

## Build and test

Use Rust with the x64 MSVC toolchain, Windows SDK, Visual Studio C++ Build Tools, Python 3 and PowerShell. Run `./tests/build-native.ps1` from the repository. Set `CARGO_TARGET_DIR` to a drive with room for release builds. The script builds the static runtime, checks notices and packages and runs the native tests. If dependencies change, refresh the notices with `python tests/native-package.py --notices` after resolving the lockfile and before rebuilding.

The entry point is `src/native/main.rs`. The files in `web/` and the old server modules document the earlier browser implementation. Only the three room illustrations are embedded from that folder. The JavaScript tests and older packaging scripts apply to the [0.3 branch snapshot](https://github.com/Kerim-Sabic/vesper/tree/v0.3.0).
