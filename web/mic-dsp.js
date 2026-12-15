// Local microphone processing. Pure code: no DOM, no network, no devices.
// It runs inside the audio worklet (web/mic-worklet.js) and in Node tests.
//
// Noise removal is RNNoise, a recurrent neural network by Jean-Marc Valin
// (Xiph.Org / Mozilla, BSD 3-Clause), run from web/rnnoise.wasm. That file is
// the unmodified build from @jitsi/rnnoise-wasm 0.2.1 (Apache-2.0). See
// third_party/rnnoise/README.md for source, hashes and licenses.

export const RATE = 48000;
export const FRAME = 480; // RNNoise works on 10 ms frames at 48 kHz.
const PCM = 32768;
const BLOCKS = 8,
  BLOCK = FRAME / BLOCKS;

export const db = (x) => (x > 1e-10 ? 20 * Math.log10(x) : -200);
export const linear = (d) => 10 ** (d / 20);
export const clamp = (x, lo, hi) => Math.min(hi, Math.max(lo, x));

// The Jitsi build minifies its names. The mapping below is taken from its
// generated loader (dist/rnnoise.js): imports a.a = emscripten_resize_heap,
// a.b = emscripten_memcpy_big; exports c = memory, d = __wasm_call_ctors,
// f = rnnoise_create, g = malloc, h = rnnoise_destroy, i = free,
// j = rnnoise_process_frame.
export function loadRnnoise(bytes) {
  let memory;
  const instance = new WebAssembly.Instance(new WebAssembly.Module(bytes), {
    a: {
      a: (requested) => {
        const need = (requested >>> 0) - memory.buffer.byteLength;
        if (need <= 0) return 1;
        try {
          memory.grow((need + 65535) >>> 16);
          return 1;
        } catch {
          return 0;
        }
      },
      b: (dest, src, count) =>
        new Uint8Array(memory.buffer).copyWithin(dest, src, src + count),
    },
  });
  const x = instance.exports;
  for (const name of ["c", "d", "f", "g", "h", "i", "j"])
    if (!x[name]) throw Error("Unexpected RNNoise build");
  memory = x.c;
  x.d();
  const state = x.f(0),
    buffer = x.g(FRAME * 4);
  if (!state || !buffer) throw Error("RNNoise could not start");
  return {
    // Denoises 480 samples in place (floats in -1..1). Returns the network's
    // estimate that the frame holds speech, 0..1.
    process(frame) {
      const heap = new Float32Array(memory.buffer, buffer, FRAME);
      for (let i = 0; i < FRAME; i++) heap[i] = frame[i] * PCM;
      const voice = x.j(state, buffer, buffer);
      // The memory may have grown and moved during the call.
      const out = new Float32Array(memory.buffer, buffer, FRAME);
      for (let i = 0; i < FRAME; i++) frame[i] = out[i] / PCM;
      return voice;
    },
    destroy() {
      x.h(state);
      x.i(buffer);
    },
  };
}

export function measure(frame) {
  let sum = 0,
    peak = 0;
  for (let i = 0; i < frame.length; i++) {
    const v = frame[i];
    sum += v * v;
    if (v > peak) peak = v;
    else if (-v > peak) peak = -v;
  }
  return { rms: Math.sqrt(sum / frame.length), peak };
}

// Keeps peaks under full scale after gain. Transparent below 0.8.
function limit(frame) {
  for (let i = 0; i < frame.length; i++) {
    const v = frame[i],
      a = v < 0 ? -v : v;
    if (a > 0.8) {
      const soft = 0.8 + 0.19 * Math.tanh((a - 0.8) / 0.19);
      frame[i] = v < 0 ? -soft : soft;
    }
  }
}

const LOOKAHEAD = 2; // frames, only while keyboard suppression is on
const FLOOR = linear(-18), // between phrases
  DUCK = linear(-42), // on a click
  OPEN = 0.5; // speech estimate that opens the gate

export function config(c = {}) {
  return {
    ai: c.ai !== false,
    keys: !!c.keys,
    gain: Number.isFinite(c.gain) ? clamp(c.gain, linear(-12), linear(18)) : 1,
  };
}

// One microphone channel: gain, RNNoise, keyboard suppression, limiter.
export class MicProcessor {
  constructor(bytes, options) {
    this.net = bytes ? loadRnnoise(bytes) : null;
    this.configure(options);
    this.speech = 0; // decaying speech estimate
    this.hold = 0; // frames left of a click duck
    this.level = 1; // current gate gain
    this.background = 1e-9; // slow energy of the room, for onset detection
    this.pending = [];
    this.work = new Float32Array(FRAME);
  }
  configure(options) {
    const next = config(options);
    if (!this.net) next.ai = next.keys = false;
    if (this.options && this.options.keys !== next.keys) {
      this.pending = [];
      this.level = 1;
      this.hold = 0;
    }
    this.options = next;
  }
  get delay() {
    return this.options.keys ? LOOKAHEAD * FRAME : 0;
  }
  // input and output hold 480 samples. Returns levels for meters.
  frame(input, output) {
    const { ai, keys, gain } = this.options;
    const x = this.work;
    for (let i = 0; i < FRAME; i++) x[i] = input[i] * gain;
    const before = measure(x);
    // A click is a jump of energy within a few milliseconds over the room.
    let burst = 0,
      total = 0;
    for (let b = 0; b < BLOCKS; b++) {
      let e = 0;
      for (let i = b * BLOCK, end = i + BLOCK; i < end; i++) e += x[i] * x[i];
      e /= BLOCK;
      total += e;
      if (e > burst) burst = e;
    }
    total /= BLOCKS;
    const onset = burst > this.background * 16 && burst > 1e-7; // 12 dB
    this.background += (total - this.background) * (onset ? 0.02 : 0.2);

    let voice = 1;
    if (ai) voice = this.net.process(x);
    if (!keys) {
      limit(x);
      output.set(x);
      const after = measure(x);
      return {
        in: before.rms,
        peak: before.peak,
        out: after.rms,
        voice: ai ? voice : null,
      };
    }
    // Decide each frame with the next frames known, so the gate is already
    // open when a word starts and a click cannot open it.
    this.pending.push({ data: x.slice(), voice, onset, in: before });
    if (this.pending.length <= LOOKAHEAD) {
      output.fill(0);
      return { in: before.rms, peak: before.peak, out: 0, voice };
    }
    const now = this.pending.shift();
    let ahead = now.voice;
    for (const p of this.pending) if (p.voice > ahead) ahead = p.voice;
    this.speech = Math.max(ahead, this.speech - 0.05);
    const talking = this.speech >= OPEN;
    if (now.onset && !talking) this.hold = 7;
    const target = talking ? 1 : this.hold > 0 ? DUCK : FLOOR;
    if (this.hold > 0) this.hold--;
    // Close fast (1 ms) so a click is caught, open over 5 ms.
    const y = now.data,
      step = target < this.level ? 1 / 48 : 1 / 240;
    let g = this.level;
    for (let i = 0; i < FRAME; i++) {
      g += (target - g) * step;
      y[i] *= g;
    }
    this.level = g;
    limit(y);
    output.set(y);
    const after = measure(y);
    return { in: before.rms, peak: before.peak, out: after.rms, voice };
  }
  destroy() {
    this.net?.destroy();
    this.net = null;
  }
}

export const TARGET = -22; // dBFS, level of speech after calibration

// Turns the levels heard during calibration into a setting. `quiet` and
// `spoken` are lists of {in, peak, voice} per 10 ms frame, measured with no
// gain and no automatic gain control.
export function calibrate(quiet, spoken) {
  const energy = (list) =>
    Math.sqrt(list.reduce((s, f) => s + f.in * f.in, 0) / list.length);
  if (quiet.length < 50 || spoken.length < 100)
    return { ok: false, why: "short" };
  const sorted = quiet.map((f) => f.in).sort((a, b) => a - b);
  const noise = sorted[sorted.length >> 1];
  const known = spoken.some((f) => f.voice != null);
  const active = spoken.filter((f) =>
    known
      ? f.voice >= 0.6 && f.in > noise * 2
      : f.in > noise * 4 && f.in > 1e-4,
  );
  if (active.length < 40) return { ok: false, why: "silent" };
  const speech = energy(active),
    peak = spoken.reduce((m, f) => Math.max(m, f.peak), 0);
  const clipped = peak >= 0.985;
  let gain = clamp(TARGET - db(speech), -12, 18);
  gain = Math.min(gain, -2 - db(peak)); // leave headroom for the loudest peak
  gain = Math.round(clamp(gain, -12, 18) * 2) / 2;
  return {
    ok: true,
    gain,
    noise: Math.round(db(noise)),
    speech: Math.round(db(speech)),
    snr: Math.round(db(speech) - db(noise)),
    clipped,
  };
}
