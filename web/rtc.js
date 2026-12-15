import {
  Adaptive,
  LABELS,
  encodingFor,
  healthOf,
  validHealth,
} from "./adaptive.js";
import { callTrack, plan } from "./mic-engine.js";

const sizes = {
  source: [null, null, 80000000],
  "4k": [3840, 2160, 55000000],
  1440: [2560, 1440, 32000000],
  1080: [1920, 1080, 16000000],
  720: [1280, 720, 6500000],
};
const kinds = ["audio", "video", "video", "audio"];
const alive = (t) => t?.readyState === "live";
const screenConstraints = ({ resolution, rate }, bounds) => {
  const [w, h] = sizes[resolution];
  const frameRate = { ideal: Number(rate), max: Number(rate) };
  // Let the captured surface define its native pixels. An oversized ideal
  // causes some tab capturers to rasterize an unnecessarily large frame.
  if (!bounds?.width || !bounds?.height) return { frameRate };
  const width = Math.min(w ?? bounds.width, bounds.width),
    height = Math.min(h ?? bounds.height, bounds.height);
  return {
    width: { ideal: width, max: width },
    height: { ideal: height, max: height },
    frameRate,
    resizeMode: resolution === "source" ? "none" : "crop-and-scale",
  };
};

async function nativeBounds(track) {
  // Chromium can report only the initial, reduced track size until the
  // capturer has produced a frame. Probe it locally before sending anything.
  const preview = document.createElement("video");
  preview.muted = true;
  preview.playsInline = true;
  preview.srcObject = new MediaStream([track]);
  let timer;
  try {
    await Promise.race([
      preview.play().catch(() => {}),
      new Promise((done) => {
        timer = setTimeout(done, 1800);
      }),
    ]);
    const caps = track.getCapabilities?.() || {},
      settings = track.getSettings();
    return {
      width: caps.width?.max || settings.width,
      height: caps.height?.max || settings.height,
    };
  } finally {
    clearTimeout(timer);
    preview.pause();
    preview.srcObject = null;
  }
}

// Request full-band Opus on both audio lines. These are ceilings, never
// displayed as measured rates. Keep the browser's negotiated payload numbers.
function forPeer(sdp) {
  return sdp
    .split(/(?=^m=)/m)
    .map((section) => {
      if (!section.startsWith("m=audio")) return section;
      const opus = section.match(/^a=rtpmap:(\d+) opus\/48000\/2/im);
      if (!opus) return section;
      const prefix = "a=fmtp:" + opus[1] + " ";
      const lines = section.split("\r\n");
      const ix = lines.findIndex((l) => l.startsWith(prefix));
      const opts = new Map(
        (ix < 0 ? [] : lines[ix].slice(prefix.length).split(";"))
          .filter(Boolean)
          .map((pair) => pair.trim().split("=")),
      );
      for (const [k, v] of Object.entries({
        stereo: 1,
        "sprop-stereo": 1,
        maxaveragebitrate: 256000,
        maxplaybackrate: 48000,
        useinbandfec: 1,
        usedtx: 0,
      }))
        opts.set(k, v);
      const line =
        prefix +
        Array.from(opts, ([key, value]) => key + "=" + value).join(";");
      if (ix < 0) lines.splice(lines.length - 1, 0, line);
      else lines[ix] = line;
      return lines.join("\r\n");
    })
    .join("")
    .replace(/^a=(?:candidate:.*|end-of-candidates)\r?\n/gm, "");
}

function codecs(t, i) {
  if (!t.setCodecPreferences) return;
  const list =
    RTCRtpReceiver.getCapabilities(t.receiver.track.kind)?.codecs || [];
  const match = (c) =>
    i === 2
      ? c.mimeType.toLowerCase() === "video/vp9" &&
        !/profile-id=[123]/.test(c.sdpFmtpLine)
      : c.mimeType.toLowerCase() === "audio/opus";
  if (list.some(match)) {
    try {
      t.setCodecPreferences([
        ...list.filter(match),
        ...list.filter((c) => !match(c)),
      ]);
    } catch {
      /* A browser may require the default codec order. */
    }
  }
}

export class MediaSession {
  constructor(prefs, callbacks) {
    this.prefs = prefs;
    Object.assign(this, callbacks);
    this.tracks = [null, null, null, null];
    this.version = [0, 0, 0, 0];
    // One setParameters at a time per sender; a queued run reads the latest state.
    this.queue = [0, 1, 2, 3].map(() => Promise.resolve());
    this.waiting = [null, null, null, null];
    this.adaptive = new Adaptive();
    this.resetStats();
  }
  resetStats() {
    this.stats = {};
    this.relay = false;
    this.previous = new Map();
    this.lastRemoteFrame = null;
    this.adaptive.reset();
    this.applied = 0;
  }
  get state() {
    const [mic, camera, screen, sound] = this.tracks.map((t) => !!alive(t));
    return { type: "state", call: !!this.pc, mic, camera, screen, sound };
  }
  get receivers() {
    return this.pc?.getTransceivers().map((t) => t.receiver.track) || [];
  }
  async open(initiator, port, alternate) {
    this.initiator = initiator;
    this.port = port;
    this.alternate = alternate;
    this.resetStats();
    const pc = (this.pc = new RTCPeerConnection({
      iceServers: [],
      bundlePolicy: "max-bundle",
    }));
    pc.onconnectionstatechange = () => {
      if (this.pc !== pc) return;
      clearTimeout(this.lostTimer);
      if (pc.connectionState === "failed") this.lost(pc);
      else if (pc.connectionState === "disconnected")
        this.lostTimer = setTimeout(() => {
          if (["disconnected", "failed"].includes(pc.connectionState))
            this.lost(pc);
        }, 7000);
      this.refresh();
    };
    if (initiator) {
      kinds.forEach((kind, i) => {
        const t = pc.addTransceiver(kind, { direction: "sendrecv" });
        codecs(t, i);
      });
      await this.describe(pc, await pc.createOffer());
    }
  }
  // Called once per peer connection when it failed or stayed disconnected 7 s.
  lost(pc) {
    if (this.pc !== pc || this.lostPc === pc) return;
    this.lostPc = pc;
    if (!this.recover)
      return this.warn(
        "Media connection lost. Leave and use a new invite to reconnect.",
      );
    Promise.resolve()
      .then(() => this.recover())
      .catch(() => {});
  }
  get level() {
    return this.prefs.protect ? this.adaptive.level : 0;
  }
  get limitLabel() {
    return LABELS[this.level];
  }
  get limited() {
    return this.level > 0;
  }
  async network(relay, ms) {
    this.relay = !!relay;
    this.adaptive.route(relay, ms, performance.now());
    await this.adapt();
  }
  // Peer's receiver report {type:'health', loss, jitter} about what we send.
  async feedback(event) {
    const health = validHealth(event);
    if (!health) return;
    this.adaptive.health(health, performance.now());
    await this.adapt();
  }
  async adapt() {
    this.adaptive.update(performance.now());
    if (this.level === this.applied) return;
    this.applied = this.level;
    await this.applyRoute();
  }
  async applyRoute() {
    await Promise.all(
      [1, 2, 3].filter((i) => this.tracks[i]).map((i) => this.sync(i)),
    );
    this.refresh();
  }
  async describe(pc, desc) {
    await pc.setLocalDescription(desc);
    if (this.pc === pc)
      this.send({ type: "rtc", kind: desc.type, sdp: forPeer(desc.sdp) });
  }
  async signal({ kind, sdp }) {
    const pc = this.pc;
    if (
      !pc ||
      pc.remoteDescription ||
      kind !== (this.initiator ? "answer" : "offer")
    )
      return;
    await pc.setRemoteDescription({ type: kind, sdp });
    if (this.pc !== pc) return;
    const transceivers = pc.getTransceivers();
    if (
      transceivers.length !== 4 ||
      transceivers.some((t, i) => t.receiver.track.kind !== kinds[i])
    )
      throw Error("Unsupported media layout");
    if (!this.initiator) {
      transceivers.forEach((t, i) => {
        t.direction = "sendrecv";
        codecs(t, i);
      });
      await this.describe(pc, await pc.createAnswer());
    }
    if (pc !== this.pc) return;
    // Only local candidates are used. Rust authenticates the peer and transports
    // the bundled encrypted WebRTC datagrams on the same route as the room.
    await pc.addIceCandidate({
      sdpMid: transceivers[0].mid,
      candidate:
        "candidate:42571 1 udp 2113937151 127.0.0.1 " + this.port + " typ host",
    });
    if (this.alternate)
      await pc.addIceCandidate({
        sdpMid: transceivers[0].mid,
        candidate:
          "candidate:42572 1 udp 2113936895 " +
          this.alternate.ip +
          " " +
          this.alternate.port +
          " typ host",
      });
    for (let i = 0; i < 4; i++) await this.sync(i);
    this.refresh();
    this.send(this.state);
  }
  sync(i) {
    if (this.waiting[i]) return this.waiting[i];
    const run = this.queue[i].then(() => {
      this.waiting[i] = null;
      return this.syncNow(i);
    });
    this.waiting[i] = run;
    this.queue[i] = run.catch(() => {});
    return run;
  }
  async syncNow(i) {
    const pc = this.pc,
      t = pc?.getTransceivers()[i];
    if (!t || pc.signalingState !== "stable" || !pc.remoteDescription) return;
    const sender = t.sender,
      track = this.tracks[i];
    await sender.replaceTrack(track);
    if (!alive(track) || pc !== this.pc) return;
    const p = sender.getParameters();
    if (!p.encodings.length) return;
    const e = p.encodings[0];
    // Capture constraints stay as chosen; protection only caps the encoder.
    Object.assign(
      e,
      encodingFor(
        i,
        this.level,
        {
          voice: this.prefs.voice,
          rate: this.prefs.rate,
          bitrate: sizes[this.prefs.resolution][2],
        },
        track.getSettings(),
      ),
    );
    if (i === 2)
      p.degradationPreference =
        this.prefs.priority === "detail"
          ? "maintain-resolution"
          : "maintain-framerate";
    try {
      await sender.setParameters(p);
    } catch {
      const basic = sender.getParameters();
      if (!basic.encodings.length) return;
      basic.encodings[0].maxBitrate = e.maxBitrate;
      try {
        await sender.setParameters(basic);
      } catch {
        this.warn("Using automatic bitrate on this browser.");
      }
    }
  }
  async set(i, track) {
    const prev = this.tracks[i];
    this.tracks[i] = track;
    if (prev !== track && prev) prev.stop();
    if (track)
      track.onended = () => {
        if (this.tracks[i] === track) this.stop(i);
      };
    try {
      await this.sync(i);
    } catch (e) {
      track?.stop();
      this.tracks[i] = null;
      throw e;
    } finally {
      this.refresh();
      this.send(this.state);
    }
  }
  async stop(i) {
    this.version[i]++;
    if (i === 2) await Promise.all([this.set(2, null), this.set(3, null)]);
    else await this.set(i, null);
  }
  async toggle(i, reopen = false) {
    if (this.tracks[i] && !reopen) {
      await this.stop(i);
      return;
    }
    if (!navigator.mediaDevices)
      throw Error("Media capture is not available here.");
    const v = ++this.version[i];
    const studio = this.prefs.voice === "studio";
    const device = (id) => (id ? { deviceId: { exact: id } } : {});
    // Studio stays unprocessed stereo. Clear voice uses the local noise
    // removal and calibration from the microphone lab when they are on, and
    // otherwise the browser's own processing as before.
    const audio = plan(this.prefs).constraints;
    const video = {
      width: { ideal: 1920 },
      height: { ideal: 1080 },
      frameRate: { ideal: 30 },
      ...device(this.prefs.cam),
    };
    const stream =
      i === 2
        ? await navigator.mediaDevices.getDisplayMedia({
            video: screenConstraints(this.prefs),
            audio: this.prefs.shareSound,
            systemAudio: this.prefs.shareSound ? "include" : "exclude",
            selfBrowserSurface: "exclude",
            // A new surface needs fresh permission for lossless crops.
            surfaceSwitching: "exclude",
          })
        : await navigator.mediaDevices.getUserMedia(
            i === 0 ? { audio } : { video },
          );
    if (this.version[i] !== v) {
      stream.getTracks().forEach((t) => t.stop());
      return;
    }
    try {
      // The microphone is processed on this PC before it is sent. Stopping
      // the processed track also stops the microphone itself.
      const track =
        i === 0
          ? await callTrack(stream, this.prefs, this.warn)
          : stream.getVideoTracks()[0];
      if (i === 0) {
        if (this.version[i] !== v) {
          track.stop();
          stream.getTracks().forEach((t) => t.stop());
          return;
        }
        track.contentHint = studio ? "music" : "speech";
      }
      if (i === 2) {
        track.contentHint = this.prefs.priority;
        // Snapshot the native bound BEFORE changing constraints. Some browsers
        // subsequently adjust their reported capabilities to the chosen size.
        this.bounds = await nativeBounds(track);
        if (
          track.getSettings().displaySurface &&
          this.bounds.width &&
          this.bounds.height
        ) {
          try {
            await track.applyConstraints(
              screenConstraints(this.prefs, this.bounds),
            );
          } catch {
            this.warn("The browser chose automatic screen quality.");
          }
        }
        if (this.version[i] !== v) {
          stream.getTracks().forEach((t) => t.stop());
          return;
        }
      }
      await this.set(i, track);
      if (i === 2) {
        const audioTrack = stream.getAudioTracks()[0] || null;
        if (audioTrack) audioTrack.contentHint = "music";
        if (alive(this.tracks[2]) && this.version[i] === v)
          await this.set(3, audioTrack);
        else audioTrack?.stop();
      }
    } catch (e) {
      stream.getTracks().forEach((t) => t.stop());
      throw e;
    }
  }
  async retune() {
    const screen = this.tracks[2];
    if (!alive(screen)) return this.adapt();
    screen.contentHint = this.prefs.priority;
    await screen.applyConstraints(screenConstraints(this.prefs, this.bounds));
    await this.sync(2);
    await this.adapt();
  }
  close() {
    clearTimeout(this.lostTimer);
    this.pc?.close();
    this.pc = null;
    this.version = this.version.map((v) => v + 1);
    this.tracks.forEach((t) => t?.stop());
    this.tracks.fill(null);
    this.resetStats();
    this.refresh();
  }
  async sample(screenActive) {
    const pc = this.pc;
    if (!pc?.remoteDescription || pc.connectionState !== "connected") return;
    const trans = pc.getTransceivers(),
      stats = await pc.getStats();
    if (this.pc !== pc) return;
    let lost = 0,
      received = 0,
      audioJitter = null,
      videoJitter = null;
    for (const v of stats.values()) {
      if (v.type !== "inbound-rtp" && v.type !== "outbound-rtp") continue;
      const i = trans.findIndex((t) => t.mid === v.mid);
      if (i < 0) continue;
      const inbound = v.type === "inbound-rtp";
      const bytes = inbound ? v.bytesReceived : v.bytesSent;
      const prev = this.previous.get(v.id);
      this.previous.set(v.id, v);
      const elapsed = prev ? v.timestamp - prev.timestamp : 0;
      const kbps =
        elapsed > 0
          ? ((bytes - (inbound ? prev.bytesReceived : prev.bytesSent)) * 8) /
            elapsed
          : null;
      const codec = stats.get(v.codecId)?.mimeType?.split("/")[1];
      if (!codec || /^(rtx|red|ulpfec)$/i.test(codec)) continue;
      const got =
        inbound && prev ? v.packetsReceived - prev.packetsReceived : 0;
      if (got > 0) {
        received += got;
        lost += Math.max(0, v.packetsLost - prev.packetsLost || 0);
        if (Number.isFinite(v.jitter)) {
          if (kinds[i] === "audio")
            audioJitter = Math.max(audioJitter ?? 0, v.jitter);
          else videoJitter = Math.max(videoJitter ?? 0, v.jitter);
        }
      }
      const datum = {
        codec,
        kbps,
        packets: v.packetsReceived ?? v.packetsSent,
        rate: stats.get(v.codecId)?.clockRate,
        level: inbound ? v.audioLevel : stats.get(v.mediaSourceId)?.audioLevel,
        samples: v.totalSamplesReceived,
        energy: v.totalAudioEnergy,
        loss: v.packetsLost,
        jitter: v.jitter,
      };
      if (i === 2) {
        datum.width = v.frameWidth;
        datum.height = v.frameHeight;
        datum.fps =
          v.framesPerSecond ??
          (elapsed > 0 && inbound
            ? ((v.framesDecoded - prev.framesDecoded) * 1000) / elapsed
            : null);
        datum.mbps = kbps == null ? null : kbps / 1000;
        if (
          inbound &&
          screenActive &&
          datum.width &&
          datum.height &&
          v.framesDecoded > 0
        ) {
          if (v.framesDecoded !== prev?.framesDecoded)
            this.lastRemoteFrame = performance.now();
          if (performance.now() - this.lastRemoteFrame < 5000) {
            this.send({
              type: "report",
              width: datum.width,
              height: datum.height,
              fps: datum.fps,
              mbps: datum.mbps,
            });
            if (!this.stats.firstFrame)
              this.stats.firstFrame = performance.now();
          }
        }
      }
      this.stats[(inbound ? "in" : "out") + i] = datum;
    }
    // Tell the peer how its media arrives (audio jitter preferred: video
    // frames span many packets and inflate it).
    const health = healthOf(lost, received, audioJitter ?? videoJitter);
    if (health) this.send(health);
    await this.adapt();
  }
}
