//! Synthetic checks only. No microphone, speaker, file or network is used.
//! "Speech" is a formant synthesiser, noise is seeded pseudo-random.

use crate::codec::{self, Decoder, Encoder, FRAME, RATE};
use crate::dsp::{Denoiser, Level, Resampler, normalized, soft_limit};
use crate::jitter::{MAX_TARGET, Playout, SLACK};
use crate::pipeline::{Downlink, Shared, Uplink};
use std::collections::VecDeque;

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0 as f32 / 4294967296.0
    }
    fn gauss(&mut self) -> f32 {
        let (a, b) = (self.next().max(1e-9), self.next());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }
}

fn db(x: f32) -> f32 {
    if x > 1e-10 { 20.0 * x.log10() } else { -200.0 }
}
fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}
fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

/// Voiced, vowel-like sound: glottal pulses through three moving formants,
/// in phrases of 1.2 s with 0.6 s pauses. Returns samples and a phrase mask.
fn speech(rate: u32, seconds: f32, level: f32) -> (Vec<f32>, Vec<bool>) {
    let n = (seconds * rate as f32) as usize;
    let r = rate as f32;
    let vowels = [
        [730.0, 1090.0, 2440.0],
        [270.0, 2290.0, 3010.0],
        [300.0, 870.0, 2240.0],
        [530.0, 1840.0, 2480.0],
        [570.0, 840.0, 2410.0],
        [440.0, 1020.0, 2240.0],
    ];
    let widths = [80.0f32, 100.0, 140.0];
    let mut state = [[0f32; 2]; 3];
    let mut rng = Rng(12345);
    let (mut out, mut mask) = (vec![0f32; n], vec![false; n]);
    let (mut phase, mut v, mut next, mut cur, mut target) = (0f32, 0usize, 0usize, vowels[0], vowels[0]);
    for i in 0..n {
        let t = i as f32 / r;
        if i >= next {
            v = (v + 1 + (rng.next() * 4.0) as usize) % vowels.len();
            target = vowels[v];
            next = i + (r * (0.12 + rng.next() * 0.12)) as usize;
        }
        let at = t % 1.8;
        let on = at < 1.2;
        let env = if on {
            (at / 0.03).min((1.2 - at) / 0.05).min(1.0)
                * (0.55 + 0.45 * (std::f32::consts::TAU * 4.3 * t).sin().powi(2))
        } else {
            0.0
        };
        let f0 = 118.0 + 22.0 * (std::f32::consts::TAU * 0.7 * t).sin() + 3.0 * (std::f32::consts::TAU * 5.1 * t).sin();
        phase += f0 / r;
        if phase >= 1.0 {
            phase -= 1.0;
        }
        let glottal = (if phase < 0.6 { (std::f32::consts::PI * phase / 0.6).sin().powi(2) } else { 0.0 }) - 0.3
            + 0.02 * rng.gauss();
        let mut s = 0.0;
        for k in 0..3 {
            cur[k] += (target[k] - cur[k]) * 0.0008 * 48000.0 / r;
            let pole = (-std::f32::consts::PI * widths[k] / r).exp();
            let y = glottal * (1.0 - pole) + 2.0 * pole * (std::f32::consts::TAU * cur[k] / r).cos() * state[k][0]
                - pole * pole * state[k][1];
            state[k][1] = state[k][0];
            state[k][0] = y;
            s += y;
        }
        out[i] = s * env;
        mask[i] = on;
    }
    let active: Vec<f32> = out.iter().zip(&mask).filter(|(_, m)| **m).map(|(v, _)| *v).collect();
    let k = level / rms(&active);
    out.iter_mut().for_each(|v| *v *= k);
    (out, mask)
}

fn pink(seed: u32, n: usize, level: f32) -> Vec<f32> {
    let mut rng = Rng(seed);
    let (mut b0, mut b1, mut b2) = (0f32, 0f32, 0f32);
    let mut out: Vec<f32> = (0..n)
        .map(|_| {
            let w = rng.gauss();
            b0 = 0.99765 * b0 + w * 0.099046;
            b1 = 0.963 * b1 + w * 0.2965164;
            b2 = 0.57 * b2 + w * 1.0526913;
            b0 + b1 + b2 + w * 0.1848
        })
        .collect();
    let k = level / rms(&out);
    out.iter_mut().for_each(|v| *v *= k);
    out
}

/// Delay (in samples) of `out` behind `reference`, by cross-correlation.
fn delay_of(reference: &[f32], out: &[f32], max: usize) -> usize {
    let span = reference.len().min(out.len()) - max;
    let from = span / 4;
    let window = (span / 2).min(48_000);
    (0..max)
        .max_by(|&a, &b| {
            let score = |d: usize| -> f32 { (from..from + window).map(|i| reference[i] * out[i + d]).sum() };
            score(a).total_cmp(&score(b))
        })
        .unwrap()
}

/// Signal to noise ratio of `out` against `reference`, both aligned.
fn snr(reference: &[f32], out: &[f32]) -> f32 {
    let n = reference.len().min(out.len());
    let signal: f32 = reference[..n].iter().map(|v| v * v).sum();
    let noise: f32 = reference[..n].iter().zip(&out[..n]).map(|(a, b)| (a - b) * (a - b)).sum();
    10.0 * (signal / noise.max(1e-20)).log10()
}

fn encode_all(signal: &[f32], first: u32) -> Vec<Vec<u8>> {
    let mut encoder = Encoder::new().unwrap();
    signal
        .chunks_exact(FRAME)
        .enumerate()
        .map(|(i, frame)| encoder.packet(frame, first.wrapping_add(i as u32)).unwrap())
        .collect()
}

/// Energy in dB of 24 bands (100 Hz to 16 kHz, log spaced) of one frame.
fn bands(frame: &[f32]) -> [f32; 24] {
    let mut out = [0f32; 24];
    for (k, slot) in out.iter_mut().enumerate() {
        let f = 100.0 * (160.0f32).powf(k as f32 / 23.0);
        let w = std::f32::consts::TAU * f / RATE as f32;
        let (mut re, mut im) = (0f32, 0f32);
        for (i, v) in frame.iter().enumerate() {
            let window = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / frame.len() as f32).cos();
            re += v * window * (w * i as f32).cos();
            im += v * window * (w * i as f32).sin();
        }
        *slot = 10.0 * ((re * re + im * im) / frame.len() as f32 + 1e-9).log10();
    }
    out
}

/// Mean log-spectral distance in dB over frames where the reference is loud.
fn spectral_distance(reference: &[f32], out: &[f32]) -> f32 {
    let (mut total, mut count) = (0f32, 0u32);
    for (a, b) in reference.chunks_exact(FRAME).zip(out.chunks_exact(FRAME)) {
        if rms(a) < 0.01 {
            continue;
        }
        let (x, y) = (bands(a), bands(b));
        let d: f32 = x.iter().zip(&y).map(|(p, q)| (p - q) * (p - q)).sum::<f32>() / 24.0;
        total += d.sqrt();
        count += 1;
    }
    total / count.max(1) as f32
}


mod cases;
