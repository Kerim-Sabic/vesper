//! Opus voice codec and the Vesper voice packet.
//!
//! Packet (at most 1100 bytes, one 20 ms frame of 48 kHz mono):
//!
//! | bytes | meaning                                  |
//! |-------|------------------------------------------|
//! | 0     | `0x56` (`V`), marks a voice packet        |
//! | 1     | format version, `1`                      |
//! | 2..6  | sequence number, big endian `u32`        |
//! | 6..   | one Opus frame, 1 to 1000 bytes          |
//!
//! The sequence number rises by one per 20 ms frame and wraps around.

use anyhow::{Result, bail, ensure};
use unsafe_libopus as opus;

pub const RATE: u32 = 48_000;
/// Samples in one packet: 20 ms at 48 kHz.
pub const FRAME: usize = 960;
pub const HEADER: usize = 6;
pub const MAX_PAYLOAD: usize = 1000;
pub const MAX_PACKET: usize = 1100;
/// Opus target. With the 6 byte header a packet stream is about 94 kbit/s
/// while talking and a few kbit/s in silence.
pub const BITRATE: i32 = 92_000;
const MAGIC: u8 = 0x56;
const VERSION: u8 = 1;

pub struct Encoder(*mut opus::OpusEncoder);
// The encoder is plain heap memory with no thread affinity.
unsafe impl Send for Encoder {}

impl Encoder {
    /// Full-band Opus in its music-grade (CELT) mode. On synthetic speech at
    /// this bitrate it measured far closer to the original than the speech
    /// (SILK hybrid) mode, also with packets missing; see tests.rs.
    pub fn new() -> Result<Self> {
        let mut error = 0;
        // SAFETY: valid arguments; the pointer is checked before use.
        let st = unsafe {
            opus::opus_encoder_create(RATE as i32, 1, opus::OPUS_APPLICATION_AUDIO, &mut error)
        };
        ensure!(!st.is_null() && error == opus::OPUS_OK, "Opus encoder failed to start ({error})");
        let enc = Encoder(st);
        // SAFETY: `st` is a live encoder; every request takes one i32.
        unsafe {
            for (request, value) in [
                (opus::OPUS_SET_BITRATE_REQUEST, BITRATE),
                (opus::OPUS_SET_VBR_REQUEST, 1),
                // Constrained: the average stays at the target bitrate.
                (opus::OPUS_SET_VBR_CONSTRAINT_REQUEST, 1),
                (opus::OPUS_SET_COMPLEXITY_REQUEST, 10),
                // Expecting some loss makes each frame lean less on the one
                // before it, so a lost packet damages less of what follows.
                (opus::OPUS_SET_PACKET_LOSS_PERC_REQUEST, 10),
                // No discontinuous transmission: the microphone switch decides
                // when packets flow, never a comfort-noise generator.
                (opus::OPUS_SET_DTX_REQUEST, 0),
            ] {
                let code = opus::opus_encoder_ctl!(enc.0, request, value);
                ensure!(code == opus::OPUS_OK, "Opus setting {request} was refused ({code})");
            }
        }
        Ok(enc)
    }

    /// Encodes exactly 960 samples into one complete voice packet.
    pub fn packet(&mut self, samples: &[f32], seq: u32) -> Result<Vec<u8>> {
        ensure!(samples.len() == FRAME, "a voice frame is {FRAME} samples, got {}", samples.len());
        let mut out = vec![0u8; HEADER + MAX_PAYLOAD];
        out[0] = MAGIC;
        out[1] = VERSION;
        out[2..6].copy_from_slice(&seq.to_be_bytes());
        // SAFETY: both buffers are valid for the lengths passed.
        let n = unsafe {
            opus::opus_encode_float(
                self.0,
                samples.as_ptr(),
                FRAME as i32,
                out[HEADER..].as_mut_ptr(),
                MAX_PAYLOAD as i32,
            )
        };
        ensure!(n > 0, "Opus could not encode the frame ({n})");
        out.truncate(HEADER + n as usize);
        Ok(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_encoder_create and dropped once.
        unsafe { opus::opus_encoder_destroy(self.0) }
    }
}

pub struct Decoder(*mut opus::OpusDecoder);
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self> {
        let mut error = 0;
        // SAFETY: valid arguments; the pointer is checked before use.
        let st = unsafe { opus::opus_decoder_create(RATE as i32, 1, &mut error) };
        ensure!(!st.is_null() && error == opus::OPUS_OK, "Opus decoder failed to start ({error})");
        Ok(Decoder(st))
    }

    fn run(&mut self, data: Option<&[u8]>, out: &mut [f32; FRAME]) -> Result<()> {
        let (ptr, len) = data.map_or((std::ptr::null(), 0), |d| (d.as_ptr(), d.len() as i32));
        // SAFETY: `out` holds FRAME samples; `ptr` is null or valid for `len`.
        let n = unsafe {
            opus::opus_decode_float(self.0, ptr, len, out.as_mut_ptr(), FRAME as i32, 0)
        };
        if n != FRAME as i32 {
            out.fill(0.0);
            bail!("Opus could not decode the frame ({n})");
        }
        // A damaged stream must never reach the speakers as a loud burst.
        for v in out.iter_mut() {
            *v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        }
        Ok(())
    }

    /// Decodes the Opus frame of one packet.
    pub fn decode(&mut self, payload: &[u8], out: &mut [f32; FRAME]) -> Result<()> {
        self.run(Some(payload), out)
    }
    /// Conceals one lost frame by extending the previous sound.
    pub fn conceal(&mut self, out: &mut [f32; FRAME]) -> Result<()> {
        self.run(None, out)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_decoder_create and dropped once.
        unsafe { opus::opus_decoder_destroy(self.0) }
    }
}

/// Splits a voice packet into its sequence number and Opus frame. Anything
/// that is not a well formed 20 ms mono voice packet is refused.
pub fn parse(packet: &[u8]) -> Result<(u32, &[u8])> {
    ensure!(packet.len() > HEADER, "voice packet is too short");
    ensure!(packet.len() <= MAX_PACKET, "voice packet is too long");
    ensure!(packet[0] == MAGIC && packet[1] == VERSION, "not a Vesper voice packet");
    let seq = u32::from_be_bytes([packet[2], packet[3], packet[4], packet[5]]);
    let payload = &packet[HEADER..];
    // SAFETY: `payload` is valid for its length and not empty.
    let (samples, channels) = unsafe {
        (
            opus::opus_packet_get_nb_samples(payload.as_ptr(), payload.len() as i32, RATE as i32),
            opus::opus_packet_get_nb_channels(payload.as_ptr()),
        )
    };
    ensure!(samples == FRAME as i32, "voice packet does not hold one 20 ms frame");
    ensure!(channels == 1, "voice packet is not mono");
    Ok((seq, payload))
}
