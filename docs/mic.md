# Microphone: local AI noise removal, keyboard suppression, calibration, test

Everything here runs in the Vesper window on this PC. No audio is sent
anywhere for processing, and the microphone opens only when the user presses
the mic button of a call, **Test microphone** or **Calibrate**.

## What the user gets (Settings, under Microphone)

- **Noise removal**: *Local AI · RNNoise* (default) or *Browser filter*. Applies to Clear voice. Studio stays unprocessed stereo.
- **Suppress keyboard and clicks**: extra gate driven by RNNoise's speech
  estimate. Adds 20 ms of delay while on.
- **Calibrate**: 2.5 s of quiet, then 5 s of talking. Sets a fixed input level
  for this microphone (speech at about -22 dBFS, peaks kept under -2 dBFS) and
  reports room noise. A calibrated level replaces automatic gain. It applies
  only to the microphone it was measured on and can be removed.
- **Test microphone**: records up to 6 s through the same chain a call uses,
  releases the microphone, then plays the result on the chosen speakers.
  *Hear original* plays the unprocessed capture for comparison. The recording
  lives in memory only and is dropped when settings close.

## How it is built

| File | Role |
|---|---|
| `web/rnnoise.wasm` | RNNoise 0.1 model, unmodified Jitsi build (see `third_party/rnnoise/`) |
| `web/mic-dsp.js` | Pure processing: wasm loader, gain, RNNoise, keyboard gate, limiter, calibration maths |
| `web/mic-worklet.js` | AudioWorklet that runs `mic-dsp.js` on the audio thread in 10 ms frames |
| `web/mic-engine.js` | `plan(prefs)`, `createChain(track, config)`, `callTrack(stream, prefs, warn)` |
| `web/mic.js`, `web/mic.css` | `setupMic({prefs, media, notify, save})` fills `#mic-lab` |
| `web/rtc.js` | Mic branch of `toggle()` uses `plan()` for constraints and `callTrack()` for the track |

Settings keys (in `prefs`, saved by the app): `denoise` (`"ai"` or `"browser"`),
`keys` (boolean), `micCal` (`{gain, noise, speech, snr, device, at}` or `null`).

Capture constraints by mode:

| Mode | echoCancellation | autoGainControl | noiseSuppression | Chain |
|---|---|---|---|---|
| Studio | off | off | off | none (as before) |
| Clear voice, Standard | on | on | on | none (as before) |
| Clear voice, Local AI | on | on | off | RNNoise |
| either Clear voice mode, calibrated | on | off | as above | fixed gain + limiter (+ RNNoise) |

Stopping the processed track stops the real microphone. If the engine cannot
start (missing wasm, blocked WebAssembly), the call falls back to the browser
filter and says so once.

Delay added: 10 ms (one RNNoise frame), 30 ms with keyboard suppression.

## Checks

```
node tests/mic.cjs        # all, about 70 s, headless muted Edge
node tests/mic.cjs dsp    # signal checks only, about 3 s
```

Synthetic sources only (`tests/mic-synth.mjs`): a formant "voice", pink and
white noise, a tonal hum and 30 ms key clicks. `getUserMedia` is replaced before
any page script runs, so the real microphone is never opened.

Measured on 2026-12-15 (synthetic signals, not people):

| Case | Result |
|---|---|
| Clean speech | level change 0.1 dB, 99 % of speech frames recognised |
| Room noise at -46 dBFS | reduced 47.5 dB |
| Speech in pink noise at -30 dBFS | noise between phrases reduced 23.4 dB, speech -1.3 dB |
| Key clicks alone | 26.6 dB with RNNoise, 63.7 dB with keyboard suppression |
| Key clicks between phrases | 29.0 dB with RNNoise, 54.5 dB with keyboard suppression |
| Phrase starts with keyboard suppression | at most 1.8 dB lost in the first 30 ms |
| Calibration of -34 dBFS speech | +12 dB, noise -60 dBFS, in Node and in Edge |
| Speed | 20 s of audio in about 0.25 s |
| In Edge, under the app's CSP | worklet + wasm run; -46 dBFS noise comes out at -92 dBFS |

Privacy assertions in the browser run: no microphone request or audio engine
when settings open; one request per button press; every track ended after each
test, calibration, call and when settings close mid-recording; no WebSocket,
RTCPeerConnection, XHR, beacon or MediaRecorder created; the only `fetch` is
`/rnnoise.wasm`; no request left 127.0.0.1; storage holds only `vesper.prefs`.

## Limits

- Not tested with a real microphone, real voices or a real keyboard. The
  numbers above describe synthetic signals. A listening pass by a person is
  still needed before calling the quality "exceptional".
- RNNoise 0.1 is trained on real recordings. It is weak on loud, steady
  synthetic noise (white noise at -34 dBFS: 5 dB) and does not remove steady
  tones or hum (0 dB), which it can mistake for voice.
- Keyboard suppression works between words. A key pressed while you are
  speaking only gets RNNoise's own reduction. It is a gate on RNNoise's speech
  estimate, not a separate neural model. Loud noise that RNNoise takes for
  speech keeps the gate open.
- Mono only. Studio mode is untouched and gets none of this.
- Calibration is a fixed gain. If the user moves far from the microphone
  afterwards, the level is not corrected; removing the calibration returns to
  automatic gain.
- The newer, larger RNNoise 0.2 model (about 1.9 MB in the Jitsi package) was
  not used; the 112 KB build keeps the app small.
