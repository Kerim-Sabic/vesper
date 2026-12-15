// Deterministic synthetic sound sources for the microphone checks. No
// recordings of people or rooms are used anywhere in these tests.
export const RATE = 48000;
export function sources(seed = 12345) {
  const rnd = () => (seed = (seed * 1664525 + 1013904223) >>> 0) / 4294967296;
  const gauss = () =>
    Math.sqrt(-2 * Math.log(rnd() + 1e-12)) * Math.cos(2 * Math.PI * rnd());
  const scale = (out, level, count = out.length) => {
    let sum = 0;
    for (const v of out) sum += v * v;
    const k = level / Math.sqrt(sum / count);
    for (let i = 0; i < out.length; i++) out[i] *= k;
    return out;
  };
  const resonator = (bw) => {
    const r = Math.exp((-Math.PI * bw) / RATE);
    let y1 = 0,
      y2 = 0;
    return (x, f) => {
      const y =
        x * (1 - r) +
        2 * r * Math.cos((2 * Math.PI * f) / RATE) * y1 -
        r * r * y2;
      y2 = y1;
      y1 = y;
      return y;
    };
  };
  return {
    // A voiced, vowel-like signal: a glottal pulse train through three moving
    // formants, in phrases of 1.2 s with 0.6 s pauses. `mask` marks phrases.
    speech(seconds, level = 0.1) {
      const n = Math.round(seconds * RATE),
        out = new Float32Array(n),
        mask = new Uint8Array(n);
      const vowels = [
        [730, 1090, 2440],
        [270, 2290, 3010],
        [300, 870, 2240],
        [530, 1840, 2480],
        [570, 840, 2410],
        [440, 1020, 2240],
      ];
      const filters = [resonator(80), resonator(100), resonator(140)];
      let phase = 0,
        v = 0,
        next = 0,
        cur = vowels[0],
        target = vowels[0],
        active = 0;
      for (let i = 0; i < n; i++) {
        const t = i / RATE;
        if (i >= next) {
          v = (v + 1 + Math.floor(rnd() * 4)) % vowels.length;
          target = vowels[v];
          next = i + RATE * (0.12 + rnd() * 0.12);
        }
        cur = cur.map((c, k) => c + (target[k] - c) * 0.0008);
        const at = t % 1.8,
          on = at < 1.2;
        const env = on
          ? Math.min(1, at / 0.03, (1.2 - at) / 0.05) *
            (0.55 + 0.45 * Math.sin(2 * Math.PI * 4.3 * t) ** 2)
          : 0;
        const f0 =
          118 +
          22 * Math.sin(2 * Math.PI * 0.7 * t) +
          3 * Math.sin(2 * Math.PI * 5.1 * t);
        phase += f0 / RATE;
        if (phase >= 1) phase -= 1;
        const glottal =
          (phase < 0.6 ? Math.sin((Math.PI * phase) / 0.6) ** 2 : 0) -
          0.3 +
          0.02 * gauss();
        let s = 0;
        filters.forEach((f, k) => (s += f(glottal, cur[k])));
        out[i] = s * env;
        if (on) {
          mask[i] = 1;
          active++;
        }
      }
      return { out: scale(out, level, active), mask };
    },
    noise(seconds, level, color = "pink") {
      const n = Math.round(seconds * RATE),
        out = new Float32Array(n);
      let b0 = 0,
        b1 = 0,
        b2 = 0;
      for (let i = 0; i < n; i++) {
        const w = gauss();
        if (color === "white") out[i] = w;
        else {
          b0 = 0.99765 * b0 + w * 0.099046;
          b1 = 0.963 * b1 + w * 0.2965164;
          b2 = 0.57 * b2 + w * 1.0526913;
          out[i] = b0 + b1 + b2 + w * 0.1848;
        }
      }
      return scale(out, level);
    },
    hum(seconds, level) {
      const n = Math.round(seconds * RATE),
        out = new Float32Array(n);
      for (let i = 0; i < n; i++)
        out[i] =
          Math.sin((2 * Math.PI * 120 * i) / RATE) +
          0.5 * Math.sin((2 * Math.PI * 240 * i) / RATE) +
          0.3 * Math.sin((2 * Math.PI * 1200 * i) / RATE);
      return scale(out, level);
    },
    // Key presses: 30 ms decaying bursts of noise and a 2 to 5 kHz ring.
    clicks(seconds, level, times) {
      const n = Math.round(seconds * RATE),
        out = new Float32Array(n);
      for (const t of times) {
        const start = Math.floor(t * RATE),
          f = 2200 + rnd() * 2600;
        for (let i = 0; i < RATE * 0.03 && start + i < n; i++)
          out[start + i] +=
            level *
            Math.exp(-i / (RATE * 0.004)) *
            (0.6 * gauss() + Math.sin((2 * Math.PI * f * i) / RATE));
      }
      return out;
    },
  };
}
export const mix = (...parts) => {
  const out = new Float32Array(parts[0].length);
  for (const p of parts)
    for (let i = 0; i < out.length; i++) out[i] += p[i] || 0;
  return out;
};
