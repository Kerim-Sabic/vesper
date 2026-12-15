// Microphone lab in settings: local noise removal, keyboard suppression,
// calibration and a private playback test. The microphone is only opened by
// the two buttons here (and by the mic button of a call). Test recordings stay
// in this window's memory, are never sent or stored, and are dropped when
// settings close.
import { RATE, calibrate, db } from "./mic-dsp.js";
import { calibration, createChain, plan } from "./mic-engine.js";
import { mark } from "./icons.js";

const TEST = 6000, // ms recorded by the test
  QUIET = 2500,
  SPEAK = 5000,
  SETTLE = 500; // ms ignored while the device settles

const HTML = `
<label>Noise removal<select id="lab-denoise">
  <option value="ai">Local AI · RNNoise</option>
  <option value="browser">Browser filter</option>
</select></label>
<label class="check"><input id="lab-keys" type="checkbox" />Suppress keyboard and clicks</label>
<small id="lab-note"></small>
<div class="lab-meter" id="lab-meter" role="meter" aria-label="Microphone level" aria-valuemin="-60" aria-valuemax="0" aria-valuenow="-60"><span></span></div>
<div class="lab-actions">
  <button type="button" id="lab-test">Test microphone</button>
  <button type="button" id="lab-calibrate">Calibrate</button>
</div>
<div class="lab-actions" id="lab-replay" hidden>
  <button type="button" id="lab-play">Play again</button>
  <button type="button" id="lab-original">Hear original</button>
</div>
<small id="lab-status" role="status"></small>
<small id="lab-cal"></small>
<button type="button" class="plain" id="lab-reset" hidden>Remove calibration</button>`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export function setupMic({ prefs, media, notify, save }) {
  const lab = document.getElementById("mic-lab");
  if (!lab || lab.dataset.ready) return null;
  lab.dataset.ready = "1";
  lab.innerHTML = HTML;
  const $ = (id) => lab.querySelector("#lab-" + id);
  mark($("test"), "mic");
  mark($("calibrate"), "pulse");
  if (prefs.denoise !== "browser") prefs.denoise = "ai";
  prefs.keys = !!prefs.keys;

  // Settings not saved yet still count: test what the dialog shows.
  const field = (id, key) => document.getElementById(id)?.value ?? prefs[key];
  const chosen = () => ({
    ...prefs,
    voice: field("voice-mode", "voice"),
    mic: field("mic-device", "mic") || "",
  });

  let job = null, // {cancel} of the running test or calibration
    take = null, // {out, raw, rate} of the last test, memory only
    player = null,
    message = "";
  const say = (text) => ($("status").textContent = message = text);
  const level = (levels) => {
    const bar = $("meter").firstElementChild;
    const value = levels ? Math.max(-60, db(levels.out)) : -60;
    bar.style.transform = "scaleX(" + (value + 60) / 60 + ")";
    bar.classList.toggle("hot", !!levels && levels.peak >= 0.985);
    $("meter").setAttribute("aria-valuenow", Math.round(value));
  };

  function update() {
    const p = plan(chosen()),
      busy = !!job;
    $("denoise").value = prefs.denoise;
    $("keys").checked = prefs.keys && p.ai;
    $("denoise").disabled = p.studio || busy;
    $("keys").disabled = !p.ai || busy;
    $("note").textContent = p.studio
      ? "Studio sends your microphone unprocessed. Noise removal applies to Clear voice."
      : p.ai
        ? "A neural network on this PC removes background noise before your voice is sent. No audio leaves this PC for processing." +
          (p.keys ? " Keyboard suppression adds 20 ms of delay." : "")
        : "Uses the noise filter built into the browser.";
    $("test").lastChild.textContent =
      job?.kind === "test" ? "Stop" : "Test microphone";
    $("calibrate").lastChild.textContent =
      job?.kind === "calibrate" ? "Cancel" : "Calibrate";
    $("test").disabled = job?.kind === "calibrate";
    $("calibrate").disabled = job?.kind === "test" || p.studio;
    $("meter").hidden = !busy;
    $("replay").hidden = !take || busy;
    $("original").hidden = !take?.raw;
    $("play").lastChild.textContent =
      player?.which === "out" ? "Stop" : "Play again";
    $("original").lastChild.textContent =
      player?.which === "raw" ? "Stop" : "Hear original";
    const cal = prefs.micCal,
      active = calibration(chosen());
    $("reset").hidden = !cal || busy;
    $("cal").textContent = !cal
      ? "Not calibrated. Vesper uses automatic gain."
      : active
        ? "Calibrated: level " +
          (cal.gain > 0 ? "+" : "") +
          cal.gain +
          " dB, room noise " +
          cal.noise +
          " dB, voice " +
          cal.snr +
          " dB above it."
        : "Calibrated for a different microphone. Calibrate again to use it here.";
  }

  async function open(config, constraints) {
    if (!navigator.mediaDevices?.getUserMedia)
      throw Error("Media capture is not available here.");
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: constraints,
    });
    // createChain stops the microphone itself if it cannot start.
    return createChain(stream.getAudioTracks()[0], config);
  }
  const blocked = (e) =>
    e?.name === "NotAllowedError"
      ? "Microphone access is blocked. Allow it for Vesper and try again."
      : e?.name === "NotFoundError" || e?.name === "OverconstrainedError"
        ? "That microphone is not available. Choose another one."
        : "Could not open the microphone.";

  function silence() {
    const p = player;
    player = null;
    if (p) {
      p.node.onended = null;
      try {
        p.node.stop();
      } catch {}
      p.ctx.close().catch(() => {});
    }
  }
  async function play(which) {
    silence();
    if (!take?.[which]) return;
    const ctx = new AudioContext({ sampleRate: take.rate });
    const speaker = field("speaker-device", "speaker");
    if (speaker && ctx.setSinkId) await ctx.setSinkId(speaker).catch(() => {});
    const data = take[which];
    const buffer = ctx.createBuffer(1, data.length, take.rate);
    buffer.copyToChannel(data, 0);
    const node = ctx.createBufferSource();
    node.buffer = buffer;
    node.connect(ctx.destination);
    player = { ctx, node, which };
    node.onended = () => {
      silence();
      say(
        "Heard on this PC only. The recording is cleared when settings close.",
      );
      update();
    };
    node.start();
    say(
      which === "out"
        ? "Playing what your friend would hear."
        : "Playing your microphone without Vesper’s processing.",
    );
    update();
  }

  // Runs one microphone session. `work` gets the chain and a `live` check.
  async function session(kind, config, constraints, work) {
    cancel();
    let chain = null,
      cancelled = false;
    const mine = (job = {
      kind,
      cancel() {
        cancelled = true;
        chain?.stop();
      },
    });
    take = null;
    update();
    try {
      say("Opening the microphone…");
      chain = await open(config, constraints);
      if (cancelled) return chain.stop();
      await work(chain, () => !cancelled && lab.offsetParent !== null, mine);
    } catch (e) {
      if (!cancelled) say(blocked(e));
    } finally {
      chain?.stop();
      level(null);
      if (job === mine) job = null;
      if (cancelled && message.endsWith("…")) say("");
      update();
    }
  }
  function cancel() {
    job?.cancel();
    job = null;
    silence();
  }

  async function test() {
    // Stop ends the recording early and plays what was captured.
    if (job?.kind === "test") return void (job.finish = true);
    if (job) return;
    const p = plan(chosen());
    let out = [],
      raw = [];
    await session("test", p, p.constraints, async (chain, live, mine) => {
      chain.listen((m) => {
        level(m.levels);
        if (m.out) (out.push(m.out), raw.push(m.raw));
      }, true);
      const end = performance.now() + TEST;
      while (live() && !mine.finish && performance.now() < end) {
        say(
          "Recording " +
            Math.ceil((end - performance.now()) / 1000) +
            " s. Speak, type, make some noise. Nothing is sent…",
        );
        await sleep(100);
      }
      chain.listen(null);
      chain.stop();
      const join = (list) => {
        const all = new Float32Array(list.length * (list[0]?.length || 0));
        list.forEach((f, i) => all.set(f, i * f.length));
        return all;
      };
      if (!live() || out.length < 20) return say("");
      take = {
        out: join(out),
        raw: p.chain && chain.ai === p.ai ? join(raw) : null,
        rate: chain.rate || RATE,
      };
      out = raw = [];
      job = null;
      if (p.ai && !chain.ai)
        notify?.("Local noise removal is unavailable. Using standard.");
      await play("out");
    });
  }

  async function runCalibration() {
    if (job) return (cancel(), say(""), update());
    const c = chosen();
    await session(
      "calibrate",
      { ai: true, keys: false, gain: 1 },
      {
        ...plan(c).constraints,
        autoGainControl: false,
        noiseSuppression: false,
      },
      async (chain, live) => {
        let frames = [];
        chain.listen((m) => {
          level(m.levels);
          frames.push(m.levels);
        });
        const phase = async (ms, text) => {
          await sleep(SETTLE);
          frames = [];
          const end = performance.now() + ms;
          while (live() && performance.now() < end) {
            say(text + " " + Math.ceil((end - performance.now()) / 1000) + "…");
            await sleep(100);
          }
          return frames;
        };
        const quiet = await phase(QUIET, "Stay quiet for a moment.");
        const spoken = await phase(SPEAK, "Now talk at your normal volume.");
        chain.stop();
        if (!live()) return say("");
        const result = calibrate(quiet, spoken);
        if (!result.ok)
          return say(
            result.why === "silent"
              ? "Vesper could not hear you. Check the microphone and try again."
              : "Calibration was interrupted. Try again.",
          );
        const before = !!calibration(prefs);
        prefs.micCal = {
          gain: result.gain,
          noise: result.noise,
          speech: result.speech,
          snr: result.snr,
          device: c.mic,
          at: Date.now(),
        };
        save?.();
        say(
          result.clipped
            ? "Calibrated, but the microphone is clipping. Lower its level in Windows sound settings."
            : result.snr < 15
              ? "Calibrated. The room is noisy, so Local AI noise removal is recommended."
              : "Calibrated for this microphone.",
        );
        if (before || calibration(prefs)) reopen();
      },
    );
  }

  // Apply a changed setting to a microphone that is already on in the call.
  function reopen() {
    if (media?.state?.mic)
      media
        .toggle(0, true)
        .catch(() => notify?.("Could not restart the microphone."));
  }

  $("denoise").onchange = () => {
    prefs.denoise = $("denoise").value;
    save?.();
    update();
    reopen();
  };
  $("keys").onchange = () => {
    prefs.keys = $("keys").checked;
    save?.();
    update();
    const p = plan(prefs);
    media?.tracks?.[0]?.micChain?.configure(p);
  };
  $("test").onclick = test;
  $("calibrate").onclick = runCalibration;
  $("play").onclick = () =>
    player?.which === "out" ? (silence(), update()) : play("out");
  $("original").onclick = () =>
    player?.which === "raw" ? (silence(), update()) : play("raw");
  $("reset").onclick = () => {
    const before = !!calibration(prefs);
    prefs.micCal = null;
    save?.();
    say("Calibration removed.");
    update();
    if (before) reopen();
  };
  // Leaving settings ends any test and forgets the recording.
  const forget = () => {
    cancel();
    take = null;
    say("");
    level(null);
    update();
  };
  lab.closest("dialog")?.addEventListener("close", forget);
  addEventListener("pagehide", forget);
  for (const id of ["voice-mode", "mic-device"])
    document.getElementById(id)?.addEventListener("change", update);
  lab.addEventListener("pointerenter", update);
  lab.addEventListener("focusin", update);
  update();
  return { update, stop: forget };
}
