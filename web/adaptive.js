// Adaptive voice protection. Pure logic, no browser APIs, so it runs in Node.
//
// Levels: 0 full, 1 camera limited, 2 moderate screen, 3 severe.
// Degrade fast on evidence (receiver loss and jitter for what we send, route
// RTT rising above its recent minimum), recover one level at a time only after
// a healthy period, and wait longer after a recovery that did not hold.

export const LABELS = [
  "",
  "Voice protection · camera reduced",
  "Voice protection · screen reduced",
  "Voice protection · low bandwidth",
];

// Bands: below `mild` is healthy, from `mild` holds the level, from
// `moderate` adds one level, from `severe` goes to level 2 or more.
export const BANDS = {
  loss: [0.005, 0.02, 0.08], // fraction of packets lost per report
  jitter: [0.02, 0.04, 0.1], // seconds
  rtt: [30, 80, 250], // ms above the route's recent minimum
};
export const TIMING = {
  degradeGap: 3000, // ms between two escalations
  recoverBase: 8000, // healthy ms needed before each step down
  recoverMax: 64000,
  failedRecovery: 15000, // congestion this soon after a step down doubles the wait
  stable: 60000, // this long without change resets the wait
  fresh: 5000, // a receiver report counts for this long
  rttWindow: 60000, // baseline is the minimum RTT over this window
};

// [width, height, fps, bitrate] ceilings per level; null means the user's own
// settings. Voice (0) is never reduced. Share sound (3) only at levels 2 and 3.
const CAPS = {
  1: [
    null,
    [640, 360, 15, 400000],
    [320, 180, 10, 150000],
    [160, 90, 5, 60000],
  ],
  2: [null, null, [1920, 1080, 30, 4000000], [1280, 720, 15, 1200000]],
};
const SOUND = [256000, 256000, 128000, 64000];

const finite = (n) => typeof n === "number" && Number.isFinite(n);
const round4 = (n) => Math.round(n * 1e4) / 1e4;

/** Sender encoding for line `i` at `level`. `full` is the user's choice:
 * {voice, rate, bitrate}; `size` the captured track settings. */
export function encodingFor(i, level, full, size = {}) {
  if (i === 0)
    return {
      maxBitrate: full.voice === "studio" ? 256000 : 128000,
      priority: "high",
      networkPriority: "high",
    };
  if (i === 3) return { maxBitrate: SOUND[level] ?? SOUND[0] };
  const own =
    i === 2
      ? { maxBitrate: full.bitrate, maxFramerate: Number(full.rate) || 30 }
      : { maxBitrate: 6500000, maxFramerate: 30 };
  const cap = CAPS[i][level];
  if (!cap) return { ...own, scaleResolutionDownBy: 1 };
  const [w, h, fps, bps] = cap,
    { width = 0, height = 0 } = size;
  return {
    maxBitrate: Math.min(own.maxBitrate, bps),
    maxFramerate: Math.min(own.maxFramerate, fps),
    scaleResolutionDownBy: Math.max(1, width / w || 1, height / h || 1),
  };
}

/** Validates a peer {type:'health', loss, jitter} event; null if malformed. */
export function validHealth(e) {
  if (!e || !finite(e.loss) || !finite(e.jitter)) return null;
  if (e.loss < 0 || e.loss > 1 || e.jitter < 0 || e.jitter > 10) return null;
  return { loss: e.loss, jitter: e.jitter };
}

/** Health message from packet deltas of everything we received this period. */
export function healthOf(lost, received, jitter) {
  if (!(lost + received > 0)) return null;
  return {
    type: "health",
    loss: round4(Math.min(1, Math.max(0, lost / (lost + received)))),
    jitter: round4(finite(jitter) ? Math.min(10, Math.max(0, jitter)) : 0),
  };
}

const band = (value, [mild, moderate, severe]) =>
  value >= severe ? 3 : value >= moderate ? 2 : value >= mild ? 1 : 0;

export class Adaptive {
  constructor() {
    this.reset();
  }
  reset() {
    this.level = 0;
    this.relay = null;
    this.loss = this.jitter = this.lastLoss = 0;
    this.heardAt = -Infinity;
    this.rtts = [];
    this.rtt = null;
    this.changedAt = this.recoveredAt = -Infinity;
    this.healthySince = null;
    this.wait = TIMING.recoverBase;
  }
  /** Route report from the transport. A new relay route starts at level 1. */
  route(relay, ms, now) {
    relay = !!relay;
    if (relay !== this.relay) {
      this.relay = relay;
      this.rtts = [];
      this.rtt = null;
      if (relay && this.level < 1) this.set(1, now);
    }
    if (!finite(ms) || ms <= 0) return;
    this.rtts = this.rtts.filter(([t]) => now - t < TIMING.rttWindow);
    this.rtts.push([now, ms]);
    this.rtt = this.rtt == null ? ms : this.rtt * 0.7 + ms * 0.3;
  }
  /** Receiver report about what we send (already validated). */
  health({ loss, jitter }, now) {
    const fresh = now - this.heardAt < TIMING.fresh;
    this.loss = fresh ? this.loss * 0.5 + loss * 0.5 : loss;
    this.jitter = fresh ? this.jitter * 0.5 + jitter * 0.5 : jitter;
    this.lastLoss = loss;
    this.heardAt = now;
  }
  /** 0 healthy, 1 hold, 2 moderate, 3 severe; null when there is no evidence. */
  severity(now) {
    let s = null;
    if (now - this.heardAt < TIMING.fresh)
      s = Math.max(
        band(this.loss, BANDS.loss),
        band(this.jitter, BANDS.jitter),
        this.lastLoss >= 0.15 ? 3 : 0,
      );
    if (this.rtt != null && this.rtts.length) {
      const base = Math.min(...this.rtts.map(([, ms]) => ms));
      // RTT alone covers both directions, so it may not force severe.
      const r = Math.min(2, band(this.rtt - base, BANDS.rtt));
      s = s == null ? (r >= 1 ? r : null) : Math.max(s, r);
    }
    return s;
  }
  set(level, now) {
    this.level = level;
    this.changedAt = now;
  }
  /** Advances the controller; returns true if the level changed. */
  update(now) {
    const s = this.severity(now);
    if (s >= 2) {
      this.healthySince = null;
      const target = Math.min(
        3,
        s === 3 ? Math.max(this.level + 1, 2) : this.level + 1,
      );
      if (target <= this.level || now - this.changedAt < TIMING.degradeGap)
        return false;
      if (now - this.recoveredAt < TIMING.failedRecovery) {
        this.wait = Math.min(TIMING.recoverMax, this.wait * 2);
        this.recoveredAt = -Infinity; // count each failed recovery once
      }
      this.set(target, now);
      return true;
    }
    if (s !== 0) {
      this.healthySince = null; // mild congestion or no evidence: hold
      return false;
    }
    this.healthySince ??= now;
    if (now - this.changedAt >= TIMING.stable) this.wait = TIMING.recoverBase;
    if (
      this.level > 0 &&
      now - this.healthySince >= this.wait &&
      now - this.changedAt >= this.wait
    ) {
      this.set(this.level - 1, now);
      this.recoveredAt = now;
      this.healthySince = now;
      return true;
    }
    return false;
  }
}
