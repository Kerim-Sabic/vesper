/** Local microphone checks: RNNoise, keyboard suppression, calibration, the
 * private playback test and the call path. Synthetic sound only. The real
 * microphone is never opened: getUserMedia is replaced before any page script
 * runs, and Edge runs headless and muted.
 *
 *   node tests/mic.cjs            all checks (about 70 s)
 *   node tests/mic.cjs dsp        signal checks only, no browser (about 3 s)
 *   BROWSER_EXE can point at another Chromium. MIC_SHOTS=dir saves screenshots.
 */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const WEB = path.join(__dirname, "..", "web");
const SYNTH = path.join(__dirname, "mic-synth.mjs");
const EDGE =
  process.env.BROWSER_EXE ||
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const SHOTS = process.env.MIC_SHOTS;
const HASH = "677147b9248aedc0a00de79dc090d1ecead37c08c8bb773a790da16109d2c487";
const results = [];
const note = (name, value) => {
  results.push([name, value]);
  console.log("•", name + (value === undefined ? "" : ": " + value));
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const load = (file) => import(pathToFileURL(file).href);

async function dsp() {
  const { MicProcessor, FRAME, db, calibrate } = await load(
    path.join(WEB, "mic-dsp.js"),
  );
  const { plan, calibration } = await load(path.join(WEB, "mic-engine.js"));
  const { sources, mix, RATE } = await load(SYNTH);
  const bytes = fs.readFileSync(path.join(WEB, "rnnoise.wasm"));
  const hash = require("node:crypto")
    .createHash("sha256")
    .update(bytes)
    .digest("hex");
  assert.equal(hash, HASH, "web/rnnoise.wasm is the vendored build");
  const third = path.join(__dirname, "..", "third_party", "rnnoise");
  assert.ok(
    fs.readFileSync(path.join(third, "README.md"), "utf8").includes(hash),
    "third_party/rnnoise/README.md records the hash",
  );
  for (const f of ["LICENSE-rnnoise.txt", "LICENSE-jitsi-rnnoise-wasm.txt"])
    assert.ok(fs.statSync(path.join(third, f)).size > 1000, f + " is shipped");

  const run = (signal, options) => {
    const p = new MicProcessor(bytes, options),
      out = new Float32Array(signal.length),
      o = new Float32Array(FRAME),
      levels = [];
    for (let i = 0; i + FRAME <= signal.length; i += FRAME) {
      levels.push(p.frame(signal.subarray(i, i + FRAME), o));
      out.set(o, i);
    }
    const delay = p.delay;
    p.destroy();
    return { out, levels, delay };
  };
  const rms = (a, from = 0, to = a.length) => {
    let s = 0;
    for (let i = from; i < to; i++) s += a[i] * a[i];
    return Math.sqrt(s / (to - from));
  };
  // Level of `out` where mask == want, from 1 s on, allowing for the delay.
  const where = (out, mask, want, delay = 0) => {
    let s = 0,
      n = 0;
    for (let i = RATE; i + delay < out.length; i++)
      if (mask[i] === want) {
        s += out[i + delay] ** 2;
        n++;
      }
    return db(Math.sqrt(s / n));
  };
  const src = sources(),
    S = 9;
  const voice = src.speech(S, 0.1);

  // 1. Clean speech passes, and the network recognises it as speech.
  {
    const r = run(voice.out, { ai: true });
    const change = db(rms(r.out, RATE)) - db(rms(voice.out, RATE));
    const during = r.levels.filter((_, k) => voice.mask[k * FRAME + 240]);
    const share = during.filter((l) => l.voice > 0.6).length / during.length;
    note("clean speech level change (dB)", change.toFixed(1));
    note("speech frames recognised", (share * 100).toFixed(0) + " %");
    assert.ok(Math.abs(change) < 1.5);
    assert.ok(share > 0.9);
  }
  // 2. Quiet room noise is removed.
  {
    const room = src.noise(S, 0.005, "pink");
    const r = run(room, { ai: true });
    const cut = db(rms(room, 3 * RATE)) - db(rms(r.out, 3 * RATE));
    note("room noise at -46 dBFS reduced by (dB)", cut.toFixed(1));
    assert.ok(cut > 30);
  }
  // 3. Speech in noise: pauses get quiet, speech keeps its level.
  {
    const room = src.noise(S, 0.03, "pink"),
      both = mix(voice.out, room);
    const r = run(both, { ai: true });
    const pause = where(both, voice.mask, 0) - where(r.out, voice.mask, 0);
    const kept = where(r.out, voice.mask, 1) - where(voice.out, voice.mask, 1);
    note("noise between phrases reduced by (dB)", pause.toFixed(1));
    note("speech level in noise, change (dB)", kept.toFixed(1));
    assert.ok(pause > 18);
    assert.ok(Math.abs(kept) < 3);
  }
  // 4. Key clicks: RNNoise alone, then with keyboard suppression.
  {
    const times = [];
    for (let t = 1.3; t < S; t += 0.17) times.push(t);
    const keys = mix(src.clicks(S, 0.15, times), src.noise(S, 0.003, "pink"));
    const plain = run(keys, { ai: true }),
      gated = run(keys, { ai: true, keys: true });
    const level = db(rms(keys, RATE));
    const alone = level - db(rms(plain.out, RATE)),
      withGate = level - db(rms(gated.out, RATE));
    note("typing alone, RNNoise (dB)", alone.toFixed(1));
    note("typing alone, with keyboard suppression (dB)", withGate.toFixed(1));
    assert.ok(alone > 15);
    assert.ok(withGate > 45);
    assert.equal(gated.delay, 960, "keyboard suppression adds 20 ms");
    assert.equal(plain.delay, 0);
    // Typing while talking: clicks between phrases go, phrases stay whole.
    const both = mix(voice.out, keys);
    const a = run(both, { ai: true }),
      b = run(both, { ai: true, keys: true });
    // The settled part of each pause, 0.25 s after a phrase ends.
    const late = new Uint8Array(voice.mask.length).fill(2);
    for (let i = 0; i < late.length; i++) {
      const at = (i / RATE) % 1.8;
      if (at > 1.45 && at < 1.75) late[i] = 0;
    }
    const before = where(both, late, 0),
      afterPlain = where(a.out, late, 0),
      afterGate = where(b.out, late, 0, b.delay);
    note("typing in pauses, RNNoise (dB)", (before - afterPlain).toFixed(1));
    note(
      "typing in pauses, with keyboard suppression (dB)",
      (before - afterGate).toFixed(1),
    );
    assert.ok(before - afterGate > before - afterPlain + 15);
    const kept =
      where(b.out, voice.mask, 1, b.delay) - where(voice.out, voice.mask, 1);
    note(
      "speech level with keyboard suppression, change (dB)",
      kept.toFixed(1),
    );
    assert.ok(Math.abs(kept) < 1.5);
    // The first 30 ms of every phrase must not be cut off by the gate.
    let lost = 0;
    for (let start = 1.8; start < S - 1; start += 1.8) {
      const i = Math.round(start * RATE),
        n = RATE * 0.03,
        j = i + b.delay;
      lost = Math.max(
        lost,
        db(rms(a.out, i, i + n)) - db(rms(b.out, j, j + n)),
      );
    }
    note("largest loss on a phrase start (dB)", lost.toFixed(1));
    assert.ok(lost < 3);
  }
  // 5. Known limits, measured so the report is honest. Not pass or fail.
  {
    const cut = (signal) =>
      (
        db(rms(signal, 3 * RATE)) -
        db(rms(run(signal, { ai: true }).out, 3 * RATE))
      ).toFixed(1);
    note(
      "limit: loud white noise (-34 dBFS) reduced by only (dB)",
      cut(src.noise(S, 0.02, "white")),
    );
    note("limit: steady tonal hum reduced by only (dB)", cut(src.hum(S, 0.02)));
  }
  // 6. Gain and limiter.
  {
    const loud = run(voice.out, { ai: false, gain: 7.9 });
    let peak = 0;
    for (const v of loud.out) peak = Math.max(peak, Math.abs(v));
    assert.ok(peak < 1, "limiter keeps peaks below full scale");
    assert.ok(peak > 0.8);
    const none = new MicProcessor(null, { ai: true, keys: true });
    assert.deepEqual(
      [none.options.ai, none.options.keys],
      [false, false],
      "without the network, sound passes through",
    );
  }
  // 7. Calibration maths.
  {
    const frames = (signal) =>
      run(signal, { ai: true }).levels.map((l) => ({
        in: l.in,
        peak: l.peak,
        voice: l.voice,
      }));
    const quiet = frames(src.noise(3, 0.001, "pink"));
    const soft = src.speech(6, 0.02);
    const spoken = frames(mix(soft.out, src.noise(6, 0.001, "pink")));
    const c = calibrate(quiet, spoken);
    note("calibration of -34 dBFS speech", JSON.stringify(c));
    assert.ok(c.ok);
    assert.ok(Math.abs(c.speech - -34) <= 2);
    assert.ok(Math.abs(c.noise - -60) <= 3);
    assert.ok(c.gain >= 8 && c.gain <= 12.5, "raised towards -22 dBFS");
    assert.equal(
      calibrate(quiet, quiet.concat(quiet, quiet)).ok,
      false,
      "silence is refused",
    );
    const hot = spoken.map((f) => ({
      ...f,
      in: f.in * 30,
      peak: Math.min(1, f.peak * 30),
    }));
    const h = calibrate(quiet, hot);
    assert.ok(h.gain < 0 && h.clipped, "a hot microphone is lowered, flagged");
    // Without the network (no speech estimate) levels alone are used.
    assert.ok(
      calibrate(
        quiet,
        spoken.map((f) => ({ ...f, voice: null })),
      ).ok,
    );
  }
  // 8. Settings to capture plan. Existing voice and studio behaviour is kept.
  {
    const row = (p) => [
      p.chain,
      p.constraints.echoCancellation,
      p.constraints.autoGainControl,
      p.constraints.noiseSuppression,
      p.constraints.channelCount.ideal,
    ];
    const base = { voice: "voice", mic: "" };
    assert.deepEqual(
      row(plan({ ...base, voice: "studio", denoise: "ai", keys: true })),
      [false, false, false, false, 2],
    );
    assert.deepEqual(row(plan({ ...base, denoise: "browser" })), [
      false,
      true,
      true,
      true,
      1,
    ]);
    const ai = plan({ ...base, keys: true });
    assert.deepEqual(row(ai), [true, true, true, false, 1]);
    assert.deepEqual([ai.ai, ai.keys], [true, true]);
    const cal = { gain: 6, device: "abc" };
    assert.equal(calibration({ mic: "abc", micCal: cal }), cal);
    assert.equal(calibration({ mic: "other", micCal: cal }), null);
    const tuned = plan({ voice: "voice", mic: "abc", micCal: cal });
    assert.equal(tuned.constraints.autoGainControl, false);
    assert.ok(Math.abs(tuned.gain - 10 ** (6 / 20)) < 1e-9);
    assert.deepEqual(tuned.constraints.deviceId, { exact: "abc" });
  }
  // 9. Speed: must be far faster than real time on the audio thread.
  {
    const long = src.noise(20, 0.02);
    const t = performance.now();
    run(long, { ai: true, keys: true });
    const ms = performance.now() - t;
    note("20 s of audio processed in (ms)", ms.toFixed(0));
    assert.ok(ms < 4000);
  }
}

// Runs in the page before anything else. Replaces the microphone with a
// synthetic stream and counts everything that could carry audio away.
function guard() {
  const spy = (window.spy = {
    gum: [],
    tracks: [],
    contexts: 0,
    ws: 0,
    pc: 0,
    fetch: [],
    xhr: 0,
    beacon: 0,
    recorder: 0,
  });
  const Ctx = window.AudioContext;
  let making = false;
  window.AudioContext = class extends Ctx {
    constructor(o) {
      super(o);
      if (!making) spy.contexts++;
    }
  };
  navigator.mediaDevices.getDisplayMedia = () =>
    Promise.reject(Error("no screen in tests"));
  navigator.mediaDevices.getUserMedia = async (c) => {
    spy.gum.push(JSON.parse(JSON.stringify(c)));
    if (c.video || !window.micSignal)
      throw new DOMException("no device", "NotFoundError");
    making = true;
    const ctx = new AudioContext({ sampleRate: 48000 });
    making = false;
    const buffer = ctx.createBuffer(1, window.micSignal.length, 48000);
    buffer.copyToChannel(window.micSignal, 0);
    const node = ctx.createBufferSource();
    node.buffer = buffer;
    node.loop = true;
    const out = ctx.createMediaStreamDestination();
    node.connect(out);
    node.start();
    const track = out.stream.getAudioTracks()[0];
    const stop = track.stop.bind(track);
    track.stop = () => {
      stop();
      ctx.close().catch(() => {});
    };
    spy.tracks.push(track);
    return out.stream;
  };
  const count = (name, key) => {
    const Real = window[name];
    if (!Real) return;
    window[name] = class extends Real {
      constructor(...a) {
        super(...a);
        spy[key]++;
      }
    };
  };
  count("WebSocket", "ws");
  count("RTCPeerConnection", "pc");
  count("XMLHttpRequest", "xhr");
  count("MediaRecorder", "recorder");
  const realFetch = window.fetch.bind(window);
  window.fetch = (u, o) => {
    spy.fetch.push(String(u?.url || u));
    return realFetch(u, o);
  };
  navigator.sendBeacon = () => {
    spy.beacon++;
    return false;
  };
}

// Stand-in for app.js: the real settings dialog and the real mic modules,
// without the Rust process or a call.
const STUB = `
import "/icons.js";
import { setupMic } from "/mic.js";
import { MediaSession } from "/rtc.js";
import { sources, mix, RATE } from "/synth.js";
const $ = (id) => document.getElementById(id);
const prefs = (window.prefs = { name: "", voice: "voice", mic: "", cam: "",
  speaker: "", resolution: "source", rate: "60", priority: "detail", protect: true });
window.notes = []; window.saves = 0;
const media = (window.media = new MediaSession(prefs, {
  send() {}, refresh() {}, warn: (t) => notes.push(t) }));
const save = () => { saves++; localStorage.setItem("vesper.prefs", JSON.stringify(prefs)); };
window.lab = setupMic({ prefs, media, notify: (t) => notes.push(t), save });
window.settings = (theme) => {
  document.documentElement.dataset.theme = theme;
  $("dialog-title").textContent = "Audio, video & profile";
  for (const el of $("dialog").querySelectorAll('[id$="-pane"]'))
    el.hidden = el.id !== "settings-pane";
  $("voice-mode").value = prefs.voice;
  for (const k of ["mic", "cam", "speaker"])
    $(k + "-device").replaceChildren(new Option("System default", ""));
  if (!$("dialog").open) $("dialog").showModal();
  lab.update();
};
const src = sources();
window.signals = {
  room: () => src.noise(6, 0.005, "pink"),
  talk: () => mix(src.speech(9, 0.1).out, src.noise(9, 0.003, "pink")),
  // 3.8 s of a quiet room, then speech at -34 dBFS.
  session: () => {
    const quiet = 3.8, total = 12, all = src.noise(total, 0.001, "pink");
    const from = quiet * RATE;
    all.set(mix(src.speech(total - quiet, 0.02).out, all.subarray(from)), from);
    return all;
  },
};
window.ready = true;
`;

async function browser() {
  const { chromium } = require("playwright-core");
  const requests = [];
  let csp = "";
  const mime = {
    html: "text/html; charset=utf-8",
    css: "text/css; charset=utf-8",
    js: "text/javascript; charset=utf-8",
    wasm: "application/wasm",
    png: "image/png",
    svg: "image/svg+xml",
  };
  const server = http.createServer((req, res) => {
    const url = req.url.split("?")[0];
    requests.push(req.method + " " + url);
    const send = (type, body) => {
      res.writeHead(200, {
        "content-type": type,
        "content-security-policy": csp,
        "x-content-type-options": "nosniff",
        "cache-control": "no-store",
      });
      res.end(body);
    };
    if (url === "/app.js") return send(mime.js, STUB);
    if (url === "/synth.js") return send(mime.js, fs.readFileSync(SYNTH));
    const name = url === "/" ? "index.html" : path.basename(url);
    const file = path.join(WEB, name);
    const type = mime[name.split(".").pop()];
    if (!type || !fs.existsSync(file)) return res.writeHead(404).end();
    send(type, fs.readFileSync(file));
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const host = "127.0.0.1:" + server.address().port;
  // The same policy src/server.rs sends.
  csp = `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; img-src 'self' blob:; connect-src 'self' ws://${host}; media-src 'self' blob:; form-action 'none'`;
  const html = fs.readFileSync(path.join(WEB, "index.html"), "utf8");
  assert.ok(
    html.includes('id="mic-lab"') && html.includes("/mic.css"),
    "settings include the microphone lab",
  );
  const edge = await chromium.launch({
    executablePath: EDGE,
    headless: true,
    args: ["--mute-audio", "--autoplay-policy=no-user-gesture-required"],
  });
  try {
    const context = await edge.newContext({
      viewport: { width: 1280, height: 900 },
    });
    const page = await context.newPage();
    const errors = [],
      outside = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    page.on(
      "request",
      (r) =>
        r.url().startsWith("http://" + host + "/") || outside.push(r.url()),
    );
    await page.addInitScript(guard);
    await page.goto("http://" + host + "/");
    await page.waitForFunction(() => window.ready);
    const spy = () =>
      page.evaluate(() => ({
        ...window.spy,
        tracks: window.spy.tracks.map((t) => t.readyState),
      }));
    const text = (id) =>
      page.evaluate((i) => document.getElementById(i).textContent.trim(), id);
    const status = (pattern, timeout = 5000) =>
      page.waitForFunction(
        (p) =>
          new RegExp(p).test(document.getElementById("lab-status").textContent),
        pattern,
        { timeout },
      );
    const shot = async (name) =>
      SHOTS &&
      (await page
        .locator("#dialog")
        .screenshot({ path: path.join(SHOTS, name + ".png") }));
    const released = async (why) =>
      assert.ok(
        (await spy()).tracks.every((t) => t === "ended"),
        why,
      );

    // A. Opening settings does not touch the microphone.
    await page.evaluate(() => window.settings("dark"));
    await sleep(600);
    let s = await spy();
    assert.equal(s.gum.length, 0, "no microphone request when settings open");
    assert.equal(s.contexts, 0, "no audio engine until a button is pressed");
    assert.equal(await page.inputValue("#lab-denoise"), "ai");
    assert.equal(await page.isChecked("#lab-keys"), false);
    assert.match(await text("lab-cal"), /^Not calibrated/);
    note("settings open without opening the microphone");
    await shot("lab-dark");
    await page.evaluate(() => window.settings("light"));
    await sleep(400); // let the theme's colour transition finish
    await shot("lab-light");
    await page.evaluate(() => window.settings("dark"));

    // B. The network runs inside the audio worklet under the app's policy.
    const cut = await page.evaluate(async () => {
      const { createChain } = await import("/mic-engine.js");
      window.micSignal = window.signals.room();
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const chain = await createChain(stream.getAudioTracks()[0], {
        ai: true,
        keys: false,
        gain: 1,
      });
      const levels = [];
      chain.listen((m) => levels.push(m.levels));
      await new Promise((r) => setTimeout(r, 4000));
      const state = chain.track.readyState;
      chain.stop();
      const tail = levels.slice(-100);
      const power = (k) =>
        20 *
        Math.log10(
          Math.sqrt(tail.reduce((a, l) => a + l[k] ** 2, 0) / tail.length),
        );
      return {
        ai: chain.ai,
        state,
        frames: levels.length,
        in: power("in"),
        out: power("out"),
      };
    });
    note(
      "in Edge: room noise at " + cut.in.toFixed(1) + " dBFS comes out at",
      cut.out.toFixed(1) + " dBFS",
    );
    assert.equal(cut.ai, true, "RNNoise started in the worklet");
    assert.equal(cut.state, "live");
    assert.ok(cut.frames > 300, "10 ms frames flow in real time");
    assert.ok(cut.in - cut.out > 25);
    await released("stopping the chain stops the microphone");

    // C. Call path through rtc.js for each setting.
    const call = (change) =>
      page.evaluate(async (c) => {
        Object.assign(window.prefs, c);
        window.micSignal = window.signals.talk();
        const before = window.spy.gum.length;
        await window.media.toggle(0);
        const t = window.media.tracks[0];
        const r = {
          live: t?.readyState,
          chain: !!t?.micChain,
          hint: t?.contentHint,
          mic: window.media.state.mic,
          asked: window.spy.gum.slice(before).map((g) => g.audio),
        };
        await window.media.stop(0);
        r.after = window.spy.tracks.map((x) => x.readyState);
        r.ended = t.readyState;
        return r;
      }, change);
    const asked = (a) => [
      a.echoCancellation,
      a.autoGainControl,
      a.noiseSuppression,
      a.channelCount.ideal,
    ];
    let r = await call({ voice: "voice", denoise: "ai" });
    assert.deepEqual(
      [r.live, r.chain, r.hint, r.mic, r.ended],
      ["live", true, "speech", true, "ended"],
    );
    assert.deepEqual(asked(r.asked[0]), [true, true, false, 1]);
    assert.ok(
      r.after.every((t) => t === "ended"),
      "turning the mic off releases the device",
    );
    r = await call({ denoise: "browser" });
    assert.deepEqual([r.live, r.chain, r.asked.length], ["live", false, 1]);
    assert.deepEqual(asked(r.asked[0]), [true, true, true, 1]);
    r = await call({ voice: "studio", denoise: "ai" });
    assert.deepEqual([r.chain, r.hint], [false, "music"]);
    assert.deepEqual(asked(r.asked[0]), [false, false, false, 2]);
    assert.ok(r.after.every((t) => t === "ended"));
    await page.evaluate(() =>
      Object.assign(window.prefs, { voice: "voice", denoise: "ai" }),
    );
    note("call path: Local AI, Standard and Studio each capture as designed");

    // D. Calibration from the button.
    await page.evaluate(() => {
      window.micSignal = window.signals.session();
      window.lab.update();
    });
    let before = (await spy()).gum.length;
    await page.click("#lab-calibrate");
    await status("^Stay quiet");
    await shot("lab-calibrating");
    await status("^Calibrated", 20000);
    const cal = await page.evaluate(() => ({
      cal: window.prefs.micCal,
      saves: window.saves,
      stored: localStorage.getItem("vesper.prefs"),
    }));
    note("calibration in Edge", JSON.stringify(cal.cal));
    assert.ok(cal.cal.gain >= 8 && cal.cal.gain <= 12.5);
    assert.ok(Math.abs(cal.cal.speech - -34) <= 3);
    assert.ok(cal.cal.noise <= -55);
    assert.ok(cal.saves >= 1);
    assert.equal(JSON.parse(cal.stored).micCal.gain, cal.cal.gain);
    assert.match(await text("lab-cal"), /^Calibrated: level \+/);
    s = await spy();
    assert.equal(s.gum.length, before + 1, "one request per calibration");
    assert.deepEqual(
      [s.gum.at(-1).audio.autoGainControl, s.gum.at(-1).audio.noiseSuppression],
      [false, false],
    );
    await released("calibration releases the microphone");
    await shot("lab-calibrated");
    r = await call({});
    assert.deepEqual(
      [r.chain, r.asked[0].autoGainControl],
      [true, false],
      "a calibrated level replaces automatic gain",
    );

    // E. Private playback test from the button.
    await page.evaluate(() => (window.micSignal = window.signals.talk()));
    before = (await spy()).gum.length;
    await page.click("#lab-test");
    await status("^Recording");
    // The level meter moves while a phrase is spoken.
    await page.waitForFunction(
      () =>
        Number(
          document.getElementById("lab-meter").getAttribute("aria-valuenow"),
        ) > -45,
      null,
      { timeout: 4000 },
    );
    await shot("lab-recording");
    await status("^Playing what your friend", 12000);
    assert.equal((await spy()).gum.length, before + 1);
    await released("the microphone is released before playback starts");
    await status("^Heard on this PC only", 12000);
    assert.equal(await page.isVisible("#lab-replay"), true);
    assert.equal(await page.isVisible("#lab-original"), true);
    await shot("lab-tested");
    await page.click("#lab-original");
    await status("^Playing your microphone without");
    assert.equal(await text("lab-original"), "Stop");
    // Closing settings stops playback and forgets the recording.
    await page.evaluate(() => document.getElementById("dialog").close());
    await sleep(200);
    assert.equal(await text("lab-status"), "");
    const hidden = () =>
      page.evaluate(() => document.getElementById("lab-replay").hidden);
    assert.equal(await hidden(), true);
    // Stop ends a recording early and still plays it.
    await page.evaluate(() => window.settings("dark"));
    await page.click("#lab-test");
    await status("^Recording");
    await sleep(1200);
    await page.click("#lab-test");
    await status("^Playing what your friend", 4000);
    // Closing settings in the middle of a recording drops it.
    await page.click("#lab-test");
    await status("^Recording");
    await page.evaluate(() => document.getElementById("dialog").close());
    await sleep(500);
    await released("closing settings releases the microphone");
    assert.equal(await hidden(), true);
    note("playback test: records, releases the mic, plays locally, forgets");

    // F. Changing settings during a call.
    await page.evaluate(() => window.settings("dark"));
    const live = await page.evaluate(async () => {
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      window.micSignal = window.signals.talk();
      await window.media.toggle(0);
      const start = window.spy.gum.length,
        first = window.media.tracks[0];
      document.getElementById("lab-keys").click();
      await wait(300);
      const keys = {
        same: window.media.tracks[0] === first,
        asked: window.spy.gum.length - start,
        pref: window.prefs.keys,
      };
      const select = document.getElementById("lab-denoise");
      select.value = "browser";
      select.dispatchEvent(new Event("change"));
      await wait(1200);
      const t = window.media.tracks[0];
      const swap = {
        chain: !!t?.micChain,
        live: t?.readyState,
        old: first.readyState,
        asked: window.spy.gum.length - start,
        keysDisabled: document.getElementById("lab-keys").disabled,
      };
      await window.media.stop(0);
      return {
        keys,
        swap,
        left: window.spy.tracks.filter((x) => x.readyState !== "ended").length,
      };
    });
    assert.deepEqual(
      live.keys,
      { same: true, asked: 0, pref: true },
      "keyboard suppression switches without reopening the mic",
    );
    // The calibration from D still applies, so Standard keeps the gain chain.
    assert.deepEqual(live.swap, {
      chain: true,
      live: "live",
      old: "ended",
      asked: 1,
      keysDisabled: true,
    });
    assert.equal(live.left, 0);
    // Studio in the (unsaved) dialog disables the lab's processing controls.
    await page.selectOption("#voice-mode", "studio");
    assert.equal(await page.isDisabled("#lab-denoise"), true);
    assert.equal(await page.isDisabled("#lab-calibrate"), true);
    assert.match(await text("lab-note"), /^Studio sends your microphone/);
    await page.selectOption("#voice-mode", "voice");
    // Removing the calibration returns to automatic gain.
    await page.click("#lab-reset");
    assert.match(await text("lab-cal"), /^Not calibrated/);
    assert.equal(await page.evaluate(() => window.prefs.micCal), null);
    note("live call: keyboard toggle is seamless, mode change restarts once");

    // G. A blocked microphone is explained, and nothing is left running.
    await page.evaluate(() => {
      navigator.mediaDevices.getUserMedia = () =>
        Promise.reject(new DOMException("denied", "NotAllowedError"));
    });
    await page.click("#lab-test");
    await status("^Microphone access is blocked");
    assert.equal(await text("lab-test"), "Test microphone");

    // H. Small window.
    await page.setViewportSize({ width: 380, height: 640 });
    const fit = await page.evaluate(() => {
      const lab = document.getElementById("mic-lab").getBoundingClientRect(),
        d = document.getElementById("dialog").getBoundingClientRect();
      return (
        lab.left >= d.left &&
        lab.right <= d.right &&
        [...document.querySelectorAll("#mic-lab button")]
          .filter((b) => b.offsetParent)
          .every((b) => b.scrollWidth <= b.clientWidth + 1)
      );
    });
    assert.ok(fit, "the lab fits a 380 px window without clipped buttons");
    await page.locator("#mic-lab").scrollIntoViewIfNeeded();
    if (SHOTS)
      await page.screenshot({ path: path.join(SHOTS, "lab-small.png") });

    // I. Privacy: nothing left the page, nothing was stored but settings.
    s = await spy();
    const stored = await page.evaluate(async () => ({
      keys: Object.keys(localStorage),
      size: JSON.stringify(localStorage).length,
      session: sessionStorage.length,
      dbs: (await indexedDB.databases()).length,
      caches: (await caches.keys()).length,
    }));
    assert.deepEqual(
      [s.ws, s.pc, s.xhr, s.beacon, s.recorder],
      [0, 0, 0, 0, 0],
      "no sockets, peer connections, uploads or recorders",
    );
    assert.ok(
      s.fetch.length > 0 && s.fetch.every((u) => u.endsWith("/rnnoise.wasm")),
      "the only fetch is the local model: " + s.fetch,
    );
    assert.deepEqual(outside, [], "no request left 127.0.0.1");
    assert.ok(
      requests.every((q) => q.startsWith("GET ")),
      "only GET requests reached the server",
    );
    assert.deepEqual(
      [stored.keys, stored.session, stored.dbs, stored.caches],
      [["vesper.prefs"], 0, 0, 0],
    );
    assert.ok(stored.size < 600, "only small settings are stored, no audio");
    assert.deepEqual(
      errors.filter((e) => !/favicon/.test(e)),
      [],
      "no page errors",
    );
    note(
      "privacy: no sockets, uploads, recorders or stored audio; only local GETs",
      [...new Set(requests)].join(" ").replace(/GET /g, ""),
    );
  } finally {
    await edge.close();
    server.close();
  }
}

(async () => {
  await dsp();
  if (process.argv[2] !== "dsp") await browser();
  console.log("\nAll microphone checks passed (" + results.length + " notes).");
})().catch((e) => {
  console.error("\nFAILED:", e);
  process.exit(1);
});
