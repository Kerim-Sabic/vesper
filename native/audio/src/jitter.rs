//! Receiving side: a bounded jitter buffer in front of the Opus decoder.
//!
//! Packets go in as they arrive (late, doubled or out of order). Audio comes
//! out in 20 ms frames, pulled by the speaker. A missing frame is concealed by
//! the decoder, which extends the previous sound and fades it. When the stream
//! stops, the output is exact digital silence. Nothing here ever generates a sound of its own.

use crate::codec::{Decoder, FRAME, parse};
use std::collections::BTreeMap;

/// Frames (20 ms each) held back before playing. Adapts between these.
pub const MIN_TARGET: u32 = 2;
pub const START_TARGET: u32 = 3;
pub const MAX_TARGET: u32 = 10;
/// Frames beyond the target that may queue before the buffer skips ahead.
pub const SLACK: u32 = 6;
/// Frames concealed in a row before the stream counts as stopped.
const MAX_CONCEAL: u32 = 5;
/// A jump this far ahead is a new stream, not loss.
const RESTART: i32 = 150;
/// Clean frames before the delay is allowed to shrink by one.
const CALM: u32 = 750;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Idle,
    Filling,
    Playing,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub played: u64,
    pub concealed: u64,
    pub late: u64,
    pub skipped: u64,
    pub refused: u64,
}

pub struct Playout {
    decoder: Decoder,
    /// Waiting packets by sequence number. Order is always decided with
    /// wrapping arithmetic relative to `next`.
    packets: BTreeMap<u32, Vec<u8>>,
    next: u32,
    state: State,
    target: u32,
    waited: u32,
    misses: u32,
    late_run: u32,
    calm: u32,
    excess: u32,
    quiet: bool,
    /// Sequence number decoded by the latest `pull`, if it played a packet.
    pub last: Option<u32>,
    pub stats: Stats,
}

impl Playout {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            decoder: Decoder::new()?,
            packets: BTreeMap::new(),
            next: 0,
            state: State::Idle,
            target: START_TARGET,
            waited: 0,
            misses: 0,
            late_run: 0,
            calm: 0,
            excess: 0,
            quiet: true,
            last: None,
            stats: Stats::default(),
        })
    }

    /// Frames currently held back, the present playout delay.
    #[cfg(test)]
    pub fn target(&self) -> u32 {
        self.target
    }
    /// Frames from the next one due up to the newest packet waiting.
    pub fn depth(&self) -> u32 {
        self.packets
            .keys()
            .map(|s| s.wrapping_sub(self.next) as i32 + 1)
            .max()
            .unwrap_or(0)
            .max(0) as u32
    }

    fn restart(&mut self, seq: u32) {
        self.packets.clear();
        self.next = seq;
        self.state = State::Filling;
        self.waited = 0;
        self.misses = 0;
        self.late_run = 0;
        self.excess = 0;
    }
    fn grow(&mut self) {
        self.target = (self.target + 1).min(MAX_TARGET);
        self.calm = 0;
    }

    /// Takes one packet from the network.
    pub fn push(&mut self, packet: &[u8]) {
        let Ok((seq, payload)) = parse(packet) else {
            self.stats.refused += 1;
            return;
        };
        if self.state == State::Idle {
            self.restart(seq);
        }
        let ahead = seq.wrapping_sub(self.next) as i32;
        if ahead < 0 {
            if self.state == State::Filling && ahead > -(MAX_TARGET as i32) {
                // An earlier packet overtaken on the way, before playback began.
                self.next = seq;
            } else {
                self.stats.late += 1;
                self.late_run += 1;
                self.grow();
                // Everything arrives too late: the delay on the path jumped.
                if self.late_run >= 3 {
                    self.restart(seq);
                } else {
                    return;
                }
            }
        } else if ahead > RESTART {
            self.restart(seq);
        } else {
            self.late_run = 0;
        }
        self.packets.entry(seq).or_insert_with(|| payload.to_vec());
        // Never hold more than the bound, whatever arrives.
        while self.depth() > MAX_TARGET + SLACK + 2 {
            let Some(oldest) = self.oldest() else { break };
            self.packets.remove(&oldest);
            self.stats.skipped += 1;
            if let Some(first) = self.oldest() {
                self.next = first;
            }
        }
    }

    fn oldest(&self) -> Option<u32> {
        let next = self.next;
        self.packets.keys().copied().min_by_key(|s| s.wrapping_sub(next) as i32)
    }

    /// Produces the next 20 ms. Always fills `out`.
    pub fn pull(&mut self, out: &mut [f32; FRAME]) {
        self.last = None;
        match self.state {
            State::Idle => return out.fill(0.0),
            State::Filling => {
                self.waited += 1;
                // Start once the first packet has aged by the target delay,
                // or sooner when a burst already filled the buffer.
                if self.waited <= self.target && self.depth() < self.target + 2 {
                    return out.fill(0.0);
                }
                self.state = State::Playing;
            }
            State::Playing => {}
        }
        // Keep the delay bounded: skip ahead when far too much is queued,
        // and shed one quiet frame when a little too much stays queued.
        let depth = self.depth();
        if depth > self.target + SLACK {
            let jump = depth - self.target;
            for _ in 0..jump {
                self.packets.remove(&self.next);
                self.next = self.next.wrapping_add(1);
            }
            self.stats.skipped += jump as u64;
            self.excess = 0;
        } else if depth > self.target + 1 {
            self.excess += 1;
            if (self.excess > 100 && self.quiet) || self.excess > 250 {
                self.packets.remove(&self.next);
                self.next = self.next.wrapping_add(1);
                self.stats.skipped += 1;
                self.excess = 0;
            }
        } else {
            self.excess = 0;
        }

        let result = if let Some(payload) = self.packets.remove(&self.next) {
            self.misses = 0;
            self.stats.played += 1;
            self.last = Some(self.next);
            self.decoder.decode(&payload, out)
        } else {
            self.misses += 1;
            if self.packets.is_empty() {
                // Ran dry while playing: the buffer was too short for this path.
                if self.misses == 1 {
                    self.grow();
                }
                if self.misses > MAX_CONCEAL {
                    // The talker stopped. Silence until packets return.
                    self.state = State::Idle;
                    self.misses = 0;
                    self.quiet = true;
                    return out.fill(0.0);
                }
            }
            self.stats.concealed += 1;
            self.decoder.conceal(out)
        };
        if result.is_err() {
            out.fill(0.0);
            self.stats.refused += 1;
        }
        self.next = self.next.wrapping_add(1);
        let energy: f32 = out.iter().map(|v| v * v).sum::<f32>() / FRAME as f32;
        self.quiet = energy < 1e-5; // below -50 dBFS
        self.calm += 1;
        if self.calm >= CALM {
            self.calm = 0;
            self.target = (self.target - 1).max(MIN_TARGET);
        }
    }
}
