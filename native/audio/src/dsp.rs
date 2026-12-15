//! Signal helpers: sample rate conversion, noise removal, level meter.

use nnnoiseless::DenoiseState;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

/// Band-limited sample rate converter (Kaiser windowed sinc), streaming.
/// Used when a device does not run at 48 kHz, for example at 44.1 kHz.
pub struct Resampler {
    step: f64,
    /// `PHASES + 1` rows of `taps` coefficients.
    table: Vec<f32>,
    taps: usize,
    history: VecDeque<f32>,
    /// Position of the next output sample, in input samples, measured from
    /// the centre tap of the oldest window still in `history`.
    position: f64,
    bypass: bool,
}

const PHASES: usize = 512;
const ZERO_CROSSINGS: f64 = 32.0;
const KAISER_BETA: f64 = 8.0;

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        k += 1.0;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let bypass = from == to;
        // When going down in rate the filter must cut at the new Nyquist.
        let cutoff = (to as f64 / from as f64).min(1.0) * 0.92;
        let half = (ZERO_CROSSINGS / cutoff).ceil() as usize;
        let taps = 2 * half;
        let mut table = vec![0f32; (PHASES + 1) * taps];
        let norm = bessel_i0(KAISER_BETA);
        for phase in 0..=PHASES {
            let frac = phase as f64 / PHASES as f64;
            let row = &mut table[phase * taps..(phase + 1) * taps];
            let mut sum = 0.0;
            for (i, c) in row.iter_mut().enumerate() {
                // Distance from the wanted point to input sample i.
                let x = i as f64 - (half as f64 - 1.0) - frac;
                let t = x / half as f64;
                let window = if t.abs() < 1.0 {
                    bessel_i0(KAISER_BETA * (1.0 - t * t).sqrt()) / norm
                } else {
                    0.0
                };
                let arg = std::f64::consts::PI * x * cutoff;
                let sinc = if arg.abs() < 1e-9 { 1.0 } else { arg.sin() / arg };
                let v = cutoff * sinc * window;
                sum += v;
                *c = v as f32;
            }
            // Unity gain at 0 Hz for every phase.
            for c in row.iter_mut() {
                *c = (*c as f64 / sum) as f32;
            }
        }
        Self {
            step: from as f64 / to as f64,
            table,
            taps,
            history: VecDeque::from(vec![0.0; taps]),
            position: 0.0,
            bypass,
        }
    }

    /// Consumes all of `input` and appends what it produces to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut VecDeque<f32>) {
        if self.bypass {
            out.extend(input.iter().copied());
            return;
        }
        self.history.extend(input.iter().copied());
        let taps = self.taps;
        loop {
            let base = self.position.floor();
            let start = base as usize;
            if start + taps >= self.history.len() {
                break;
            }
            let exact = (self.position - base) * PHASES as f64;
            let phase = exact.floor() as usize;
            let blend = (exact - phase as f64) as f32;
            let a = &self.table[phase * taps..(phase + 1) * taps];
            let b = &self.table[(phase + 1) * taps..(phase + 2) * taps];
            let (mut low, mut high) = (0f32, 0f32);
            for (i, v) in self.history.range(start..start + taps).enumerate() {
                low += v * a[i];
                high += v * b[i];
            }
            out.push_back(low + (high - low) * blend);
            self.position += self.step;
        }
        let done = self.position.floor() as usize;
        self.history.drain(..done.min(self.history.len()));
        self.position -= done as f64;
    }
}

/// RNNoise speech denoiser (nnnoiseless), in 10 ms frames at 48 kHz.
pub struct Denoiser {
    state: Box<DenoiseState<'static>>,
    input: [f32; DenoiseState::FRAME_SIZE],
    output: [f32; DenoiseState::FRAME_SIZE],
    /// The network's first frame is not usable; fade in over the second.
    frames: u32,
}

pub const DENOISE_FRAME: usize = DenoiseState::FRAME_SIZE;
const PCM: f32 = 32768.0;

impl Denoiser {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            input: [0.0; DENOISE_FRAME],
            output: [0.0; DENOISE_FRAME],
            frames: 0,
        }
    }
    /// Cleans 480 samples in place and returns the speech estimate, 0 to 1.
    pub fn process(&mut self, frame: &mut [f32]) -> f32 {
        debug_assert_eq!(frame.len(), DENOISE_FRAME);
        for (i, v) in frame.iter().enumerate() {
            self.input[i] = v.clamp(-1.0, 1.0) * PCM;
        }
        let voice = self.state.process_frame(&mut self.output, &self.input);
        let n = DENOISE_FRAME as f32;
        for (i, v) in frame.iter_mut().enumerate() {
            let gain = match self.frames {
                0 => 0.0,
                1 => i as f32 / n,
                _ => 1.0,
            };
            let s = self.output[i] / PCM * gain;
            *v = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        }
        self.frames = self.frames.saturating_add(1);
        voice
    }
}

/// A level for a meter, shared between an audio thread and the GUI.
/// Stored as 0..1 where 0 is -60 dBFS or less and 1 is full scale.
#[derive(Default)]
pub struct Level(AtomicU32);

impl Level {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn clear(&self) {
        self.0.store(0f32.to_bits(), Ordering::Relaxed);
    }
    /// Feeds a block of samples lasting `seconds`. Rises at once, falls at
    /// about 1.0 per 0.35 s so a meter is readable.
    pub fn feed(&self, samples: &[f32], seconds: f32) {
        let now = normalized(samples);
        let fallen = self.get() - seconds / 0.35;
        self.0.store(now.max(fallen).clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

/// RMS of a block mapped from -60..0 dBFS onto 0..1.
pub fn normalized(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
    if rms <= 1e-3 {
        return 0.0;
    }
    (1.0 + 20.0 * rms.log10() / 60.0).clamp(0.0, 1.0)
}

/// Gentle limiter for the speaker path: transparent below 0.8, never above 1.
pub fn soft_limit(v: f32) -> f32 {
    let a = v.abs();
    if a <= 0.8 {
        v
    } else {
        (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh()).copysign(v)
    }
}
