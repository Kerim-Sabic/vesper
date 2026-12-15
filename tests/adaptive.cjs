/* Focused checks for web/adaptive.js and its use in web/rtc.js.
 * Run: node tests/adaptive.cjs   (no browser, no network, no devices) */
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const load = (f) =>
  import(pathToFileURL(path.join(__dirname, "..", "web", f)).href);
let clock = 0;
Object.defineProperty(performance, "now", {
  value: () => clock,
  configurable: true,
});

const full = { voice: "studio", rate: 60, bitrate: 55000000 };
const uhd = { width: 3840, height: 2160 };
const ok = { loss: 0, jitter: 0.005 };

test("voice is never reduced; camera is reduced before screen", async () => {
  const { encodingFor } = await load("adaptive.js");
  for (let level = 0; level < 4; level++)
    assert.deepEqual(encodingFor(0, level, full), encodingFor(0, 0, full));
  const at = (i, l) => encodingFor(i, l, full, uhd);
  assert.deepEqual(at(2, 0), {
    maxBitrate: 55000000,
    maxFramerate: 60,
    scaleResolutionDownBy: 1,
  });
  assert.deepEqual(at(2, 1), at(2, 0), "level 1 keeps the screen untouched");
  assert.equal(at(1, 0).scaleResolutionDownBy, 1);
  assert.ok(at(1, 1).maxBitrate < at(1, 0).maxBitrate);
  assert.equal(at(2, 2).scaleResolutionDownBy, 2); // 4K -> 1080p
  assert.equal(at(2, 3).scaleResolutionDownBy, 3); // 4K -> 720p
  for (let l = 1; l < 4; l++) {
    assert.ok(
      at(1, l).maxBitrate / at(1, 0).maxBitrate <
        at(2, l).maxBitrate / at(2, 0).maxBitrate,
    );
    assert.ok(at(1, l).maxBitrate <= at(1, l - 1).maxBitrate);
    assert.ok(at(2, l).maxBitrate <= at(2, l - 1).maxBitrate);
  }
  assert.equal(at(3, 1).maxBitrate, at(3, 0).maxBitrate);
  assert.ok(at(3, 3).maxBitrate < at(3, 2).maxBitrate);
  // The user's lower choices stay the ceiling.
  const low = encodingFor(
    2,
    2,
    { rate: 10, bitrate: 3000000 },
    {
      width: 1280,
      height: 720,
    },
  );
  assert.deepEqual(low, {
    maxBitrate: 3000000,
    maxFramerate: 10,
    scaleResolutionDownBy: 1,
  });
  assert.equal(encodingFor(1, 3, full, {}).scaleResolutionDownBy, 1);
});

test("health messages are validated and well formed", async () => {
  const { validHealth, healthOf } = await load("adaptive.js");
  for (const bad of [
    null,
    {},
    { loss: NaN, jitter: 0 },
    { loss: 0, jitter: Infinity },
    { loss: -0.1, jitter: 0 },
    { loss: 1.5, jitter: 0 },
    { loss: "0", jitter: 0 },
    { loss: 0, jitter: 11 },
  ])
    assert.equal(validHealth(bad), null, JSON.stringify(bad));
  assert.deepEqual(validHealth({ type: "health", loss: 0.25, jitter: 0.01 }), {
    loss: 0.25,
    jitter: 0.01,
  });
  assert.equal(healthOf(0, 0, 0.1), null);
  assert.deepEqual(healthOf(1, 299, 0.0123456), {
    type: "health",
    loss: 0.0033,
    jitter: 0.0123,
  });
  assert.deepEqual(healthOf(5, 0, NaN), { type: "health", loss: 1, jitter: 0 });
});

// Feeds one report per second; returns the level after each step.
function run(a, seconds, report, rtt) {
  const levels = [];
  for (let s = 0; s < seconds; s++) {
    clock += 1000;
    if (report) a.health(report, clock);
    if (rtt != null) a.route(a.relay, rtt, clock);
    a.update(clock);
    levels.push(a.level);
  }
  return levels;
}

test("relay starts protected and reaches HD only after healthy reports", async () => {
  const { Adaptive } = await load("adaptive.js");
  const a = new Adaptive();
  a.route(false, 20, clock);
  assert.deepEqual(run(a, 5, ok), [0, 0, 0, 0, 0]);
  a.route(true, 60, clock);
  assert.equal(a.level, 1);
  assert.ok(
    run(a, 30).every((l) => l === 1),
    "no evidence: hold",
  );
  const levels = run(a, 10, ok);
  assert.equal(levels[6], 1);
  assert.equal(levels.at(-1), 0, "healthy relay recovers to full HD");
});

test("congestion degrades fast and recovers one level at a time", async () => {
  const { Adaptive } = await load("adaptive.js");
  const a = new Adaptive();
  a.route(false, 20, clock);
  run(a, 2, ok);
  assert.deepEqual(
    run(a, 8, { loss: 0.04, jitter: 0.01 }),
    [1, 1, 1, 2, 2, 2, 3, 3],
  );
  assert.deepEqual(
    run(a, 4, { loss: 0.01, jitter: 0.01 }),
    [3, 3, 3, 3],
    "mild holds",
  );
  const up = run(a, 30, ok);
  const steps = up
    .map((l, s) => (l !== (up[s - 1] ?? 3) ? s : -1))
    .filter((s) => s >= 0);
  assert.deepEqual(up.at(-1), 0);
  assert.equal(steps.length, 3);
  assert.ok(steps[1] - steps[0] >= 8 && steps[2] - steps[1] >= 8);

  const b = new Adaptive();
  run(b, 1, ok);
  assert.deepEqual(
    run(b, 1, { loss: 0.2, jitter: 0 }),
    [2],
    "severe jumps to 2",
  );
  assert.deepEqual(run(b, 4, { loss: 0.2, jitter: 0 }), [2, 2, 3, 3]);
  assert.equal(Math.max(...run(b, 20, { loss: 0.3, jitter: 0.5 })), 3);
});

test("a recovery that does not hold doubles the wait", async () => {
  const { Adaptive, TIMING } = await load("adaptive.js");
  const a = new Adaptive();
  run(a, 1, ok);
  run(a, 2, { loss: 0.05, jitter: 0 });
  assert.equal(a.level, 1);
  // Smoothed loss settles in ~3 s, then 8 healthy seconds are needed.
  const first = run(a, 14, ok).indexOf(0);
  assert.ok(first >= 8 && first <= 12, String(first));
  run(a, 2, { loss: 0.05, jitter: 0 });
  assert.equal(a.level, 1);
  assert.equal(a.wait, TIMING.recoverBase * 2);
  const second = run(a, 30, ok).indexOf(0);
  assert.ok(second >= 15, String(second));
});

test("rising route RTT counts as congestion, a flat high RTT does not", async () => {
  const { Adaptive } = await load("adaptive.js");
  const a = new Adaptive();
  a.route(true, 150, clock);
  run(a, 10, ok, 150);
  assert.equal(a.level, 0, "high but steady RTT is fine");
  const levels = run(a, 6, ok, 300);
  assert.ok(Math.max(...levels) >= 1, levels.join());
  assert.equal(a.wait, 16000, "doubled once, not per escalation");
  assert.equal(run(a, 50, ok, 150).at(-1), 0);
});

test("stale reports freeze recovery", async () => {
  const { Adaptive } = await load("adaptive.js");
  const a = new Adaptive();
  run(a, 3, { loss: 0.2, jitter: 0 });
  run(a, 5); // the last report goes stale
  const held = a.level;
  assert.ok(held >= 2);
  assert.ok(run(a, 60).every((l) => l === held));
});

// ---- MediaSession with a fake peer connection ----

const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const flush = async () => {
  for (let k = 0; k < 5; k++) await Promise.resolve();
};
class Sender {
  constructor() {
    this.params = { encodings: [{}] };
    this.tx = 0;
    this.busy = false;
    this.errors = 0;
  }
  async replaceTrack(t) {
    this.track = t;
  }
  getParameters() {
    return structuredClone({
      ...this.params,
      transactionId: String(++this.tx),
    });
  }
  async setParameters(p) {
    // Chromium rejects overlapping calls and stale transaction ids.
    if (this.busy || p.transactionId !== String(this.tx)) {
      this.errors++;
      throw Error("InvalidStateError");
    }
    this.busy = true;
    await wait(2);
    this.busy = false;
    this.params = structuredClone(p);
  }
}
function fakePc() {
  const transceivers = ["audio", "video", "video", "audio"].map((kind, i) => ({
    mid: String(i),
    sender: new Sender(),
    receiver: { track: { kind } },
  }));
  return {
    transceivers,
    signalingState: "stable",
    remoteDescription: {},
    connectionState: "connected",
    getTransceivers: () => transceivers,
    stats: new Map(),
    async getStats() {
      return this.stats;
    },
    close() {},
  };
}
const track = (settings) => ({
  readyState: "live",
  async applyConstraints() {},
  getSettings: () => settings,
  stop() {},
});

async function session(protect = true) {
  const { MediaSession } = await load("rtc.js");
  const sent = [],
    warnings = [];
  const prefs = {
    protect,
    voice: "studio",
    resolution: "4k",
    rate: 60,
    priority: "detail",
  };
  const m = new MediaSession(prefs, {
    send: (e) => sent.push(e),
    refresh() {},
    warn: (w) => warnings.push(w),
  });
  m.pc = fakePc();
  m.tracks = [
    track({}),
    track({ width: 1920, height: 1080 }),
    track(uhd),
    track({}),
  ];
  await Promise.all([0, 1, 2, 3].map((i) => m.sync(i)));
  return {
    m,
    sent,
    warnings,
    prefs,
    enc: (i) => m.pc.transceivers[i].sender.params.encodings[0],
  };
}

test("overlapping updates never race setParameters and end on the final level", async () => {
  const { m, warnings, enc } = await session();
  m.adaptive.route(false, 20, clock);
  const jobs = [];
  for (let s = 0; s < 12; s++) {
    clock += 1000;
    jobs.push(m.feedback({ type: "health", loss: 0.3, jitter: 0.2 }));
    jobs.push(m.network(true, 80));
    jobs.push(m.sync(2), m.sync(1));
  }
  await Promise.all(jobs);
  assert.equal(m.level, 3);
  assert.equal(m.limited, true);
  assert.equal(m.limitLabel, "Voice protection · low bandwidth");
  assert.deepEqual(warnings, []);
  for (const t of m.pc.transceivers) assert.equal(t.sender.errors, 0);
  assert.equal(enc(2).scaleResolutionDownBy, 3);
  assert.equal(enc(2).maxFramerate, 15);
  assert.equal(enc(0).maxBitrate, 256000);
  assert.equal(enc(0).priority, "high");
  assert.equal(
    m.pc.transceivers[2].sender.params.degradationPreference,
    "maintain-resolution",
  );
  for (let s = 0; s < 60; s++) {
    clock += 1000;
    await m.feedback({ type: "health", ...ok });
  }
  assert.equal(m.level, 0);
  assert.equal(m.limitLabel, "");
  assert.equal(enc(2).scaleResolutionDownBy, 1);
  assert.equal(enc(2).maxBitrate, 55000000);
  assert.equal(enc(2).maxFramerate, 60);
});

test("protection off keeps full quality; turning it on applies the level", async () => {
  const { m, prefs, enc } = await session(false);
  for (let s = 0; s < 5; s++) {
    clock += 1000;
    await m.feedback({ type: "health", loss: 0.3, jitter: 0 });
  }
  assert.equal(m.level, 0);
  assert.equal(m.limited, false);
  assert.equal(enc(2).scaleResolutionDownBy, 1);
  prefs.protect = true;
  await m.retune();
  assert.ok(m.level >= 2);
  assert.ok(enc(2).scaleResolutionDownBy > 1);
  assert.ok(enc(3).maxBitrate < 256000);
});

test("malformed feedback is ignored", async () => {
  const { m } = await session();
  for (const e of [
    { type: "health", loss: "1", jitter: 0 },
    { type: "health", loss: 2, jitter: 0 },
  ])
    await m.feedback(e);
  assert.equal(m.adaptive.heardAt, -Infinity);
});

test("sample sends loss deltas and audio jitter of received media", async () => {
  const { m, sent } = await session();
  const put = (lost, received, jitter, ts) => {
    m.pc.stats = new Map([
      [
        "c",
        { id: "c", type: "codec", mimeType: "audio/opus", clockRate: 48000 },
      ],
      [
        "v",
        { id: "v", type: "codec", mimeType: "video/VP9", clockRate: 90000 },
      ],
      [
        "a",
        {
          id: "a",
          type: "inbound-rtp",
          mid: "0",
          codecId: "c",
          timestamp: ts,
          bytesReceived: 0,
          packetsReceived: received,
          packetsLost: lost,
          jitter,
        },
      ],
      [
        "s",
        {
          id: "s",
          type: "inbound-rtp",
          mid: "2",
          codecId: "v",
          timestamp: ts,
          bytesReceived: 0,
          packetsReceived: received * 10,
          packetsLost: lost,
          jitter: 0.5,
          framesDecoded: 0,
        },
      ],
    ]);
  };
  put(0, 100, 0.01, 0);
  await m.sample(false);
  assert.equal(
    sent.filter((e) => e.type === "health").length,
    0,
    "needs a delta",
  );
  put(10, 200, 0.012, 1000);
  await m.sample(false);
  const h = sent.filter((e) => e.type === "health").at(-1);
  assert.deepEqual(h, {
    type: "health",
    loss: +(20 / 1120).toFixed(4),
    jitter: 0.012,
  });
  put(10, 200, 0.012, 2000);
  await m.sample(false);
  assert.equal(
    sent.filter((e) => e.type === "health").length,
    1,
    "no packets, no report",
  );
});

test("recover is called once when media fails or stays disconnected 7 s", async () => {
  const { MediaSession } = await load("rtc.js");
  const { mock } = require("node:test");
  mock.timers.enable({ apis: ["setTimeout"] });
  try {
    let calls = 0;
    globalThis.RTCPeerConnection = function () {
      Object.assign(this, { connectionState: "new", close() {} });
    };
    const m = new MediaSession(
      { protect: true },
      {
        send() {},
        refresh() {},
        warn() {},
        recover: () => calls++,
      },
    );
    await m.open(false, 1);
    const pc = m.pc;
    const to = (s) => {
      pc.connectionState = s;
      pc.onconnectionstatechange();
    };
    to("disconnected");
    mock.timers.tick(5000);
    to("connected");
    mock.timers.tick(10000);
    await flush();
    assert.equal(calls, 0, "short blip");
    to("disconnected");
    mock.timers.tick(7000);
    await flush();
    assert.equal(calls, 1);
    to("failed");
    await flush();
    assert.equal(calls, 1, "once per connection");
    await m.open(false, 1);
    m.pc.connectionState = "failed";
    m.pc.onconnectionstatechange();
    await flush();
    assert.equal(calls, 2);
    m.close();
  } finally {
    mock.timers.reset();
  }
});
