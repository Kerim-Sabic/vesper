//! The two voice paths without any device attached, so they can be tested
//! with synthetic sound: microphone samples to packets, packets to speaker
//! samples.

use crate::codec::{Encoder, FRAME, RATE};
use crate::dsp::{DENOISE_FRAME, Denoiser, Level, Resampler, soft_limit};
use crate::jitter::Playout;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// State shared by the GUI thread and the audio threads.
pub struct Shared {
    pub playout: Mutex<Playout>,
    pub input_level: Level,
    pub output_level: Level,
    volume: AtomicU32,
    /// Sequence number of the next packet. Keeps counting across microphone
    /// switches so the far side never sees a number twice.
    pub seq: AtomicU32,
    pub input_error: Mutex<Option<String>>,
    pub output_error: Mutex<Option<String>>,
}

impl Shared {
    pub fn new() -> anyhow::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            playout: Mutex::new(Playout::new()?),
            input_level: Level::default(),
            output_level: Level::default(),
            volume: AtomicU32::new(1f32.to_bits()),
            seq: AtomicU32::new(0),
            input_error: Mutex::new(None),
            output_error: Mutex::new(None),
        }))
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
    pub fn set_volume(&self, volume: f32) {
        let v = if volume.is_finite() { volume.clamp(0.0, 1.5) } else { 1.0 };
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// Microphone side: mono samples at the device rate in, voice packets out.
pub struct Uplink {
    shared: Arc<Shared>,
    resampler: Resampler,
    at48: VecDeque<f32>,
    denoiser: Denoiser,
    part: [f32; DENOISE_FRAME],
    frame: Vec<f32>,
    encoder: Encoder,
}

impl Uplink {
    pub fn new(shared: Arc<Shared>, device_rate: u32) -> anyhow::Result<Self> {
        Ok(Self {
            shared,
            resampler: Resampler::new(device_rate, RATE),
            at48: VecDeque::new(),
            denoiser: Denoiser::new(),
            part: [0.0; DENOISE_FRAME],
            frame: Vec::with_capacity(FRAME),
            encoder: Encoder::new()?,
        })
    }

    /// Feeds captured sound. `sink` receives each finished packet.
    pub fn push(&mut self, mono: &[f32], mut sink: impl FnMut(Vec<u8>)) {
        self.resampler.push(mono, &mut self.at48);
        while self.at48.len() >= DENOISE_FRAME {
            for (slot, v) in self.part.iter_mut().zip(self.at48.drain(..DENOISE_FRAME)) {
                *slot = if v.is_finite() { v } else { 0.0 };
            }
            self.denoiser.process(&mut self.part);
            self.shared.input_level.feed(&self.part, DENOISE_FRAME as f32 / RATE as f32);
            self.frame.extend_from_slice(&self.part);
            if self.frame.len() == FRAME {
                let seq = self.shared.seq.fetch_add(1, Ordering::Relaxed);
                if let Ok(packet) = self.encoder.packet(&self.frame, seq) {
                    sink(packet);
                }
                self.frame.clear();
            }
        }
    }
}

/// Speaker side: pulls decoded voice and delivers mono at the device rate.
pub struct Downlink {
    shared: Arc<Shared>,
    resampler: Resampler,
    ready: VecDeque<f32>,
    frame: [f32; FRAME],
    device_rate: u32,
}

impl Downlink {
    pub fn new(shared: Arc<Shared>, device_rate: u32) -> Self {
        Self {
            shared,
            resampler: Resampler::new(RATE, device_rate),
            ready: VecDeque::new(),
            frame: [0.0; FRAME],
            device_rate,
        }
    }

    /// Fills `out` with the next mono samples for the speaker.
    pub fn render(&mut self, out: &mut [f32]) {
        while self.ready.len() < out.len() {
            match self.shared.playout.lock() {
                Ok(mut playout) => playout.pull(&mut self.frame),
                Err(_) => self.frame.fill(0.0),
            }
            let volume = self.shared.volume();
            for v in self.frame.iter_mut() {
                *v *= volume;
            }
            self.resampler.push(&self.frame, &mut self.ready);
        }
        let count = out.len();
        for (slot, v) in out.iter_mut().zip(self.ready.drain(..count)) {
            *slot = soft_limit(v);
        }
        self.shared
            .output_level
            .feed(out, out.len() as f32 / self.device_rate as f32);
    }
}
