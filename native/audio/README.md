# vesper-audio

Native voice for Vesper 0.4: microphone and speakers through WASAPI, Opus,
speech noise removal and a jitter buffer. No browser, no external program,
no DLL, no C toolchain.

## API

```rust
pub fn devices() -> (Vec<String>, Vec<String>);            // (inputs, outputs), names only
pub struct Voice;
impl Voice {
    pub fn new(output: Option<String>, send: tokio::sync::mpsc::Sender<Vec<u8>>) -> anyhow::Result<Self>;
    pub fn set_mic(&mut self, input: Option<String>, enabled: bool) -> anyhow::Result<()>;
    pub fn receive(&mut self, packet: Vec<u8>);
    pub fn levels(&self) -> (f32, f32);                    // (input, output), 0..1
    pub fn set_volume(&mut self, volume: f32);             // 0..1.5
    pub fn error(&self) -> Option<String>;
}
pub fn encode_test(samples: &[f32], seq: u32) -> anyhow::Result<Vec<u8>>;   // 960 samples
pub fn decode_test(packet: &[u8]) -> anyhow::Result<Vec<f32>>;             // 960 samples
```

Behaviour worth knowing when wiring it in:

- `Voice::new` opens the speakers and nothing else. It does not fail when the
  named speakers are missing (falls back to the default) or when there are no
  speakers at all (keeps retrying every 2 s); `error()` says what is wrong.
- `set_mic(input, true)` is the only call that opens a microphone. A named
  microphone that does not exist is an `Err`. Calling it again switches
  microphones. `set_mic(_, false)` and dropping the `Voice` close it.
- While the microphone is on, one packet per 20 ms goes to `send` with
  `try_send`; if the channel is full the packet is dropped. While it is off,
  nothing is sent.
- `levels()`: 0 is -60 dBFS or quieter, 1 is full scale. Input is the cleaned
  signal that is being sent, and 0 while the microphone is off.
- `error()` returns the current device problem in plain words, or `None`.
  A microphone that fails mid-call is closed and stays closed until the user
  switches it on again. Speakers are reopened automatically.
- `Voice` is `Send`. Devices live on a private thread; every method returns
  quickly (opening a microphone takes as long as Windows needs, typically
  well under 100 ms).
- `encode_test` / `decode_test` use the same encoder settings and packet
  layout as a live call (bytes are identical, see the tests), without devices
  and without noise removal. Opus has state from frame to frame, so a stream
  is recognised by consecutive `seq`. For two streams in one process use
  distant ranges, for example one from 0 and one from 1_000_000.

## Packet

| bytes | meaning |
|---|---|
| 0 | `0x56` |
| 1 | version, `1` |
| 2..6 | sequence number, big endian `u32`, +1 per 20 ms, wraps |
| 6.. | one Opus frame: 48 kHz, mono, 20 ms, full-band CELT |

9 bytes in digital silence, about 240 while talking, largest seen 360, hard
limit 1006. About 95 kbit/s on the wire while talking.

## How it works

```
microphone (any rate, any channels) -> mono -> 48 kHz resampler -> RNNoise
  -> Opus encoder -> packet -> send

receive -> jitter buffer -> Opus decoder (conceals lost frames)
  -> volume -> resampler to device rate -> soft limiter -> speakers
```

- **Codec**: `unsafe-libopus` 0.2, a Rust translation of libopus 1.3.1
  (BSD-3-Clause). Target 92 kbit/s, constrained VBR, complexity 10, expected
  loss 10 %. Full-band CELT mode was chosen by measurement: on synthetic
  speech it reproduced the waveform at 31 dB SNR against 3 dB for the
  speech (SILK hybrid) mode with in-band FEC, and stayed closer to the
  original with 5 % and 15 % of packets missing as well.
- **Noise removal**: `nnnoiseless` 0.5 (RNNoise in Rust, BSD-3-Clause), always
  on for the microphone.
- **Jitter buffer**: starts 60 ms behind, adapts between 40 and 200 ms (grows
  on every underrun or late packet, shrinks after 15 s without one), never
  queues more than 360 ms, skips ahead when a stalled link delivers a burst,
  resynchronises after a delay jump or a restarted stream, and goes to exact
  silence 100 ms after the last packet.
- **No tones, no loopback**: no code path generates sound. Without packets the
  speakers get zeros. Microphone samples only ever go to the encoder.
- **Devices**: cpal 0.18 (WASAPI shared mode). Streams use the device's own
  format; conversion to and from 48 kHz mono is done here.

## Checks

From `C:\Users\kerim\Vesper`, with the release environment set:

```
cargo test --manifest-path native/audio/Cargo.toml --release -- --nocapture
```

11 tests, all synthetic (a formant "voice", seeded noise, sines). They never
open a device; `devices()` is called once and only reads names.

One more test opens the default speakers through `Voice`, plays nothing but
digital silence, and never touches a microphone. It is ignored by default:

```
cargo test --manifest-path native/audio/Cargo.toml --release -- --ignored speakers_open
```

## Limits

- Not listened to by a person and not run with a real microphone. Quality
  figures come from synthetic signals.
- No echo cancellation and no automatic gain. With loudspeakers instead of
  headphones the other side can hear themselves. Windows' own microphone
  enhancements, if enabled for the device, still apply.
- Noise removal cannot be switched off through this API, and RNNoise is weak
  on steady tones and loud hiss.
- No redundancy on the wire. A lost packet is concealed (20 ms of extended
  sound), not recovered. Bursts longer than about 60 ms are audible.
- Clock drift between the two PCs is absorbed by dropping or concealing one
  20 ms frame now and then, preferably in a quiet moment.
- A named device is matched by its name. Two devices with the same name
  cannot be told apart.
