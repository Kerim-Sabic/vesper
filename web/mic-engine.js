// Builds the local microphone chain: microphone -> audio worklet (RNNoise,
// keyboard suppression, calibrated gain) -> a new track. Everything runs in
// this window. The only request made is for /rnnoise.wasm from Vesper itself.
import { RATE, linear } from "./mic-dsp.js";

let wasm = null;
function network() {
  wasm ||= fetch(new URL("./rnnoise.wasm", import.meta.url))
    .then((r) => {
      if (!r.ok) throw Error("RNNoise is missing");
      return r.arrayBuffer();
    })
    .catch((e) => {
      wasm = null;
      throw e;
    });
  return wasm;
}

// A calibration belongs to the microphone it was measured on.
export function calibration(prefs) {
  const c = prefs.micCal;
  return c && Number.isFinite(c.gain) && (c.device || "") === (prefs.mic || "")
    ? c
    : null;
}

// What the chosen settings mean for capture and processing. Studio stays
// unprocessed. `ai` defaults to on; `browser` keeps the browser's own filter.
export function plan(prefs) {
  const studio = prefs.voice === "studio";
  const ai = !studio && prefs.denoise !== "browser";
  const cal = studio ? null : calibration(prefs);
  return {
    studio,
    ai,
    keys: ai && !!prefs.keys,
    gain: cal ? linear(cal.gain) : 1,
    chain: ai || !!cal,
    constraints: {
      sampleRate: { ideal: RATE },
      channelCount: { ideal: studio ? 2 : 1 },
      echoCancellation: !studio,
      // A calibrated level replaces automatic gain; RNNoise replaces the
      // browser's noise filter so speech is not processed twice.
      autoGainControl: !studio && !cal,
      noiseSuppression: !studio && !ai,
      ...(prefs.mic ? { deviceId: { exact: prefs.mic } } : {}),
    },
  };
}

// Wraps a live microphone track. Resolves to {track, ai, configure, listen,
// stop}. Stopping the returned track also stops the microphone itself.
export async function createChain(raw, { ai, keys, gain }) {
  const ctx = new AudioContext({
    sampleRate: RATE,
    latencyHint: "interactive",
  });
  let node, source;
  const stop = () => {
    node?.port.postMessage({ stop: true });
    if (node) node.port.onmessage = null;
    source?.disconnect();
    node?.disconnect();
    raw.stop();
    if (ctx.state !== "closed") ctx.close().catch(() => {});
  };
  try {
    const bytes = ai ? await network().catch(() => null) : null;
    await ctx.audioWorklet.addModule(
      new URL("./mic-worklet.js", import.meta.url),
    );
    if (ctx.state === "suspended") ctx.resume().catch(() => {});
    node = new AudioWorkletNode(ctx, "vesper-mic", {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      channelCount: 1,
      channelCountMode: "explicit",
      outputChannelCount: [1],
      processorOptions: {
        wasm: bytes ? bytes.slice(0) : null,
        config: { ai, keys, gain },
      },
    });
    let listener = null;
    const started = await new Promise((done, fail) => {
      const timer = setTimeout(() => fail(Error("Audio engine timeout")), 5000);
      node.onprocessorerror = () => fail(Error("Audio engine failed"));
      node.port.onmessage = ({ data }) => {
        if (data.ready) {
          clearTimeout(timer);
          done(data);
        } else listener?.(data);
      };
    });
    source = ctx.createMediaStreamSource(new MediaStream([raw]));
    const sink = ctx.createMediaStreamDestination();
    sink.channelCount = 1;
    source.connect(node).connect(sink);
    const track = sink.stream.getAudioTracks()[0];
    const end = track.stop.bind(track);
    let stopped = false;
    track.stop = () => {
      if (stopped) return;
      stopped = true;
      end();
      stop();
    };
    // The microphone was unplugged or revoked: end the processed track too.
    raw.onended = () => {
      if (stopped) return;
      track.stop();
      track.dispatchEvent(new Event("ended"));
    };
    return {
      track,
      ai: started.ai,
      rate: ctx.sampleRate,
      configure: (config) => node.port.postMessage({ config }),
      // on receives {levels} per 10 ms, plus raw/out samples when capturing.
      listen(on, capture = false) {
        listener = on;
        node.port.postMessage({ meter: !!on, capture: !!on && capture });
      },
      stop: () => track.stop(),
    };
  } catch (e) {
    stop();
    throw e;
  }
}

let warned = false;
// For the call: returns the track to send. Falls back to the plain microphone
// (with the browser's own filter) if the local engine cannot start.
export async function callTrack(stream, prefs, warn) {
  const raw = stream.getAudioTracks()[0],
    p = plan(prefs);
  if (!p.chain || !raw) return raw;
  const again = () =>
    navigator.mediaDevices.getUserMedia({
      audio: {
        ...p.constraints,
        autoGainControl: true,
        noiseSuppression: true,
      },
    });
  let chain;
  try {
    chain = await createChain(raw, p);
  } catch {
    // createChain stopped the microphone; open it again without the chain.
    if (!warned) warn?.("Local noise removal is unavailable. Using standard.");
    warned = true;
    return (await again()).getAudioTracks()[0];
  }
  if (p.ai && !chain.ai) {
    chain.stop();
    if (!warned) warn?.("Local noise removal is unavailable. Using standard.");
    warned = true;
    return (await again()).getAudioTracks()[0];
  }
  chain.track.micChain = chain;
  return chain.track;
}
