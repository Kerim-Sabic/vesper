//! Vesper native voice.
//!
//! Microphone and speakers through WASAPI (cpal), full-band Opus at 48 kHz
//! mono in 20 ms frames at about 94 kbit/s, RNNoise speech denoising, and a
//! bounded, adaptive jitter buffer with loss concealment.
//!
//! * The microphone opens only on `Voice::set_mic(_, true)` and closes on
//!   `set_mic(_, false)` or when the `Voice` is dropped.
//! * Nothing is ever synthesised: no tones, no comfort noise. Without
//!   packets the speakers receive exact digital silence.
//! * The microphone is never routed to the local speakers.
//! * All methods return quickly and are meant for the GUI thread. Devices
//!   live on a private thread.
//!
//! Packet layout: see [`codec`](crate::codec) (6 byte header with a `u32`
//! sequence number, then one Opus frame; at most 1100 bytes, typically 250).

mod codec;
mod device;
mod dsp;
mod jitter;
mod pipeline;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use std::sync::mpsc::{Sender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Names of the available microphones and speakers: `(inputs, outputs)`.
/// Only reads names. No device is opened and no microphone is activated.
/// Pass a name to [`Voice::new`] or [`Voice::set_mic`]; `None` means the
/// system default.
pub fn devices() -> (Vec<String>, Vec<String>) {
    device::names()
}

/// One side of a voice call.
pub struct Voice {
    shared: Arc<pipeline::Shared>,
    events: Sender<device::Event>,
    thread: Option<JoinHandle<()>>,
}

impl Voice {
    /// Opens the speakers (`output`, or the default) and waits for packets.
    /// The microphone stays closed. Encoded packets (at most 1100 bytes each,
    /// one per 20 ms while the microphone is on) are handed to `send` with
    /// `try_send`; when the channel is full the packet is dropped.
    ///
    /// Missing speakers are not fatal: the call still works one way and
    /// [`Voice::error`] says what is wrong while Vesper keeps retrying.
    pub fn new(output: Option<String>, send: tokio::sync::mpsc::Sender<Vec<u8>>) -> Result<Self> {
        let shared = pipeline::Shared::new()?;
        let (events, commands) = std::sync::mpsc::channel();
        let (ready, started) = sync_channel(1);
        let engine = device::Engine::new(shared.clone(), send, events.clone(), output);
        let thread = std::thread::Builder::new()
            .name("vesper-voice".into())
            .spawn(move || engine.run(commands, ready))
            .context("could not start the voice thread")?;
        let voice = Self { shared, events, thread: Some(thread) };
        started
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| device::request_timeout())?;
        Ok(voice)
    }

    /// Turns the microphone on or off. `input` chooses the microphone by
    /// name (`None` is the system default). This is the only call that
    /// opens a microphone. Calling it again while on switches microphones.
    pub fn set_mic(&mut self, input: Option<String>, enabled: bool) -> Result<()> {
        let (reply, answer) = sync_channel(1);
        self.events
            .send(device::Event::SetMic { input, enabled, reply })
            .map_err(|_| device::request_timeout())?;
        answer
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| device::request_timeout())?
    }

    /// Takes one voice packet from the other side. Malformed, late or
    /// doubled packets are ignored.
    pub fn receive(&mut self, packet: Vec<u8>) {
        if let Ok(mut playout) = self.shared.playout.lock() {
            playout.push(&packet);
        }
    }

    /// Meter levels `(input, output)` from 0 to 1, where 0 is -60 dBFS or
    /// quieter and 1 is full scale. Input is what is being sent (after noise
    /// removal) and is 0 while the microphone is off.
    pub fn levels(&self) -> (f32, f32) {
        (self.shared.input_level.get(), self.shared.output_level.get())
    }

    /// Speaker volume for the other side's voice, 0 to 1.5 (1 is unchanged).
    pub fn set_volume(&mut self, volume: f32) {
        self.shared.set_volume(volume);
    }

    /// The current device problem, if any, in words for the user. Cleared
    /// when the device works again or the microphone is switched.
    pub fn error(&self) -> Option<String> {
        let read = |slot: &Mutex<Option<String>>| slot.lock().ok().and_then(|s| s.clone());
        read(&self.shared.input_error).or_else(|| read(&self.shared.output_error))
    }
}

impl Drop for Voice {
    /// Closes the microphone and the speakers.
    fn drop(&mut self) {
        let _ = self.events.send(device::Event::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A codec kept between calls of the test functions, recognised by its
/// sequence numbers.
struct TestStream<T> {
    last: u32,
    used: u64,
    codec: T,
}

static TEST_ENCODERS: Mutex<Vec<TestStream<codec::Encoder>>> = Mutex::new(Vec::new());
static TEST_DECODERS: Mutex<Vec<TestStream<codec::Decoder>>> = Mutex::new(Vec::new());
static TEST_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Finds the stream that `seq` continues (the closest one at most `reach`
/// behind, least recently used on a tie) or starts a new one.
fn test_stream<T>(
    list: &mut Vec<TestStream<T>>,
    seq: u32,
    reach: u32,
    make: impl FnOnce() -> Result<T>,
) -> Result<(&mut T, u32)> {
    let used = TEST_CLOCK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let found = list
        .iter()
        .enumerate()
        .filter(|(_, s)| (1..=reach).contains(&seq.wrapping_sub(s.last)))
        .min_by_key(|(_, s)| (seq.wrapping_sub(s.last), s.used))
        .map(|(i, _)| i);
    let index = match found {
        Some(i) => i,
        None => {
            if list.len() >= 8 {
                let oldest = (0..list.len()).min_by_key(|&i| list[i].used).unwrap_or(0);
                list.swap_remove(oldest);
            }
            list.push(TestStream { last: seq.wrapping_sub(1), used, codec: make()? });
            list.len() - 1
        }
    };
    let stream = &mut list[index];
    let gap = seq.wrapping_sub(stream.last);
    stream.last = seq;
    stream.used = used;
    Ok((&mut stream.codec, gap))
}

/// Encodes 960 samples (20 ms, 48 kHz mono, -1..1) into one voice packet,
/// with the same codec settings and packet layout as a live call but without
/// any device or noise removal.
///
/// Opus carries state from frame to frame, so calls with consecutive `seq`
/// continue one stream. Any other `seq` starts a fresh stream. To run two
/// streams at once in one process, give them distant ranges (for example one
/// from 0 and one from 1_000_000).
pub fn encode_test(samples: &[f32], seq: u32) -> Result<Vec<u8>> {
    ensure!(samples.len() == codec::FRAME, "encode_test needs exactly 960 samples");
    let mut list = TEST_ENCODERS.lock().unwrap_or_else(|e| e.into_inner());
    let (encoder, _) = test_stream(&mut list, seq, 1, codec::Encoder::new)?;
    encoder.packet(samples, seq)
}

/// Decodes one voice packet into 960 samples. Packets of one stream are
/// recognised by rising sequence numbers; up to 50 missing packets in between
/// are treated as loss and concealed inside the decoder, as in a live call.
/// A packet that is not a valid voice packet is an error.
pub fn decode_test(packet: &[u8]) -> Result<Vec<f32>> {
    let (seq, payload) = codec::parse(packet)?;
    let mut list = TEST_DECODERS.lock().unwrap_or_else(|e| e.into_inner());
    let (decoder, gap) = test_stream(&mut list, seq, 51, codec::Decoder::new)?;
    let mut out = [0f32; codec::FRAME];
    // Keep the decoder in step across lost packets.
    for _ in 1..gap.min(6) {
        let _ = decoder.conceal(&mut out);
    }
    decoder.decode(payload, &mut out)?;
    Ok(out.to_vec())
}
