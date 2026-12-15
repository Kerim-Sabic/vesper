// Native GPU screen sharing, browser side.
//
// Presenter: asks Rust what this PC can do, lets the person pick a display,
// shows a local preview decoded from the real encoder output, and only after
// "Share this display" tells Rust to send frames to the friend.
// Viewer: reorders the per-frame QUIC streams, decodes H.264 with WebCodecs
// (hardware preferred, low latency) and exposes the result as a video track.
//
// Wire frame (from src/gpu.rs): [255,254] + 22-byte header + Annex B unit.
//   2 version  3 flags (1 key, 2 end, 4 local preview)  4 seq u32
//   8 micros u64  16 width u16  18 height u16  20 fps  21 level  22 session u16
import { icon } from "./icons.js";

const HEADER = 24;
const MAX_FRAME = 8 * 1024 * 1024;
const KEY = 1,
  END = 2,
  PREVIEW = 4;
const REORDER_MS = 80; // how long a missing frame may hold back later ones
const REORDER_MAX = 12; // frames buffered while waiting for a missing one
// Decoder backlog (in time) before skipping to the next IDR. A fresh hardware
// decoder needs a moment to start, so the first picture gets a full second.
const BACKLOG_S = 0.1;
const STARTUP_S = 1;

export function parseFrame(buf) {
  const b =
    buf instanceof ArrayBuffer
      ? new Uint8Array(buf)
      : ArrayBuffer.isView(buf)
        ? new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
        : null;
  if (!b || b.length < HEADER || b.length > MAX_FRAME) return null;
  if (b[0] !== 255 || b[1] !== 254 || b[2] !== 1) return null;
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const flags = b[3];
  const f = {
    key: !!(flags & KEY),
    end: !!(flags & END),
    preview: !!(flags & PREVIEW),
    seq: v.getUint32(4),
    micros: Number(v.getBigUint64(8)),
    width: v.getUint16(16),
    height: v.getUint16(18),
    fps: b[20],
    level: b[21],
    session: v.getUint16(22),
    data: b.subarray(HEADER),
  };
  if (!f.end && f.data.length < 5) return null;
  return f;
}

// "avc1.PPCCLL" from the first SPS in an access unit.
export function codecOf(data) {
  for (let i = 0; i + 7 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1) {
      if ((data[i + 3] & 0x1f) === 7) {
        const h = (n) => n.toString(16).padStart(2, "0");
        return "avc1." + h(data[i + 4]) + h(data[i + 5]) + h(data[i + 6]);
      }
      i += 2;
    }
  }
  return null;
}

/** One decoding pipeline: reorder -> VideoDecoder -> video track. */
function createSink() {
  let decoder = null,
    codec = "",
    session = -1,
    next = -1,
    needKey = true,
    waitingSince = 0,
    writer = null,
    generator = null,
    canvas = null,
    timer = 0,
    started = false;
  const held = new Map();
  const stats = { received: 0, decoded: 0, dropped: 0, skipped: 0, errors: 0 };
  // Last second of arrivals and decoded pictures, for telemetry.
  const arrived = [],
    shown = [];
  let width = 0,
    height = 0;
  const trim = (list, now) => {
    while (list.length && now - list[0][0] > 1000) list.shift();
  };
  function telemetry() {
    const now = performance.now();
    trim(arrived, now);
    trim(shown, now);
    const bits = arrived.reduce((sum, [, n]) => sum + n * 8, 0);
    return {
      width,
      height,
      fps: shown.length,
      mbps: Math.round(bits / 1e4) / 100,
      codec: codec || null,
    };
  }

  function track() {
    if (generator || canvas) return generator || canvas.track;
    if (typeof MediaStreamTrackGenerator === "function") {
      generator = new MediaStreamTrackGenerator({ kind: "video" });
      writer = generator.writable.getWriter();
      return generator;
    }
    const c = document.createElement("canvas");
    canvas = {
      c,
      g: c.getContext("2d"),
      track: c.captureStream().getVideoTracks()[0],
    };
    return canvas.track;
  }
  function show(frame) {
    stats.decoded++;
    started = true;
    const now = performance.now();
    shown.push([now, 1]);
    trim(shown, now);
    width = frame.displayWidth;
    height = frame.displayHeight;
    if (writer) {
      // Never queue behind a slow consumer: drop instead.
      if (writer.desiredSize !== null && writer.desiredSize <= 0) {
        stats.dropped++;
        frame.close();
        return;
      }
      writer.write(frame).catch(() => frame.close());
      return;
    }
    if (canvas) {
      if (canvas.c.width !== frame.displayWidth)
        canvas.c.width = frame.displayWidth;
      if (canvas.c.height !== frame.displayHeight)
        canvas.c.height = frame.displayHeight;
      canvas.g.drawImage(frame, 0, 0);
    }
    frame.close();
  }
  function resetDecoder() {
    if (decoder && decoder.state !== "closed") decoder.close();
    decoder = null;
    codec = "";
    needKey = true;
    started = false;
  }
  function configure(f) {
    const c = codecOf(f.data);
    if (!c) return false;
    if (decoder && c === codec) return true;
    resetDecoder();
    decoder = new VideoDecoder({
      output: show,
      error: () => {
        stats.errors++;
        resetDecoder();
      },
    });
    decoder.configure({
      codec: c,
      hardwareAcceleration: "prefer-hardware",
      optimizeForLatency: true,
    });
    codec = c;
    return true;
  }
  function decode(f) {
    if (needKey && !f.key) {
      stats.skipped++;
      return;
    }
    if (f.key && !configure(f)) {
      stats.errors++;
      return;
    }
    if (!decoder || decoder.state !== "configured") return;
    const limit = Math.max(
      4,
      Math.ceil((f.fps || 60) * (started ? BACKLOG_S : STARTUP_S)),
    );
    if (decoder.decodeQueueSize > limit && !f.key) {
      needKey = true; // the decoder is behind: catch up at the next IDR
      stats.skipped++;
      return;
    }
    needKey = false;
    try {
      decoder.decode(
        new EncodedVideoChunk({
          type: f.key ? "key" : "delta",
          timestamp: f.micros,
          data: f.data,
        }),
      );
    } catch {
      stats.errors++;
      resetDecoder();
    }
  }
  // Deliver frames in sequence; a gap that does not fill quickly is skipped
  // and decoding resumes at the next IDR.
  function drain(force) {
    for (;;) {
      if (held.has(next)) {
        const f = held.get(next);
        held.delete(next);
        next = (next + 1) >>> 0;
        decode(f);
        waitingSince = 0;
        continue;
      }
      if (!held.size) return;
      if (!waitingSince) waitingSince = performance.now();
      if (
        !force &&
        held.size < REORDER_MAX &&
        performance.now() - waitingSince < REORDER_MS
      ) {
        clearTimeout(timer);
        timer = setTimeout(() => drain(false), REORDER_MS);
        return;
      }
      // Give up on the gap: jump to the oldest IDR we hold, or wait for one.
      const seqs = [...held.keys()].sort((a, b) => (a - b) | 0);
      const key = seqs.find((s) => held.get(s).key);
      for (const s of seqs) {
        if (key !== undefined && s >= key) break;
        held.delete(s);
        stats.dropped++;
      }
      needKey = true;
      waitingSince = 0;
      if (key === undefined) {
        next = -1;
        return;
      }
      next = key;
    }
  }
  function push(f) {
    stats.received++;
    const now = performance.now();
    arrived.push([now, f.data.length]);
    trim(arrived, now);
    if (f.session !== session) {
      session = f.session;
      held.clear();
      next = -1;
      resetDecoder();
    }
    if (next === -1) {
      // Waiting for a starting IDR. It may arrive after the frames that
      // follow it, so hold a few and start at the earliest IDR seen.
      held.set(f.seq, f);
      const seqs = [...held.keys()].sort((a, b) => (a - b) | 0);
      const key = seqs.find((s) => held.get(s).key);
      if (key === undefined) {
        while (held.size > REORDER_MAX) {
          held.delete(seqs.shift());
          stats.skipped++;
        }
        return;
      }
      for (const s of seqs) {
        if (s === key) break;
        held.delete(s);
        stats.skipped++;
      }
      next = key;
      drain(false);
      return;
    }
    if (((f.seq - next) | 0) < 0) {
      stats.dropped++; // late duplicate or already skipped
      return;
    }
    held.set(f.seq, f);
    drain(false);
  }
  function close() {
    clearTimeout(timer);
    held.clear();
    resetDecoder();
    writer?.close().catch(() => {});
    generator?.stop();
    canvas?.track.stop();
    writer = generator = canvas = null;
    session = -1;
    next = -1;
  }
  return { push, close, track, stats, telemetry };
}

export function createGPU({ send, notify, media, prefs, refresh }) {
  let remote = null, // sink for the friend's share
    preview = null, // sink for our own confirmation preview
    remoteTrack = null,
    remoteSession = null,
    remoteEnded = false,
    live = false,
    session = 0,
    requestedMonitor = null,
    confirming = false,
    previewCallback = null,
    probed = null,
    dialog = null,
    resolveStart = null,
    stats = null,
    lastSeen = 0,
    watchdog = 0;

  const say = (text) => notify?.(text);
  const ask = (op, extra = {}) => send({ type: "gpu", op, ...extra });

  // ------------------------------------------------------- confirmation UI
  function build() {
    if (dialog) return dialog;
    dialog = document.createElement("dialog");
    dialog.className = "gpu-dialog";
    dialog.setAttribute("aria-labelledby", "gpu-title");
    const head = document.createElement("div");
    head.className = "dialog-title";
    const h = document.createElement("h2");
    h.id = "gpu-title";
    h.textContent = "Share a display";
    const x = document.createElement("button");
    x.className = "icon";
    x.type = "button";
    x.setAttribute("aria-label", "Cancel");
    x.append(icon("close"));
    x.onclick = cancel;
    head.append(h, x);
    const lead = document.createElement("p");
    lead.className = "gpu-lead";
    const list = document.createElement("div");
    list.className = "gpu-displays";
    list.setAttribute("role", "radiogroup");
    list.setAttribute("aria-label", "Display");
    const frame = document.createElement("div");
    frame.className = "gpu-preview";
    const video = document.createElement("video");
    video.muted = true;
    video.autoplay = true;
    video.playsInline = true;
    const wait = document.createElement("span");
    wait.className = "gpu-wait";
    frame.append(video, wait);
    const info = document.createElement("small");
    info.className = "gpu-info";
    const go = document.createElement("button");
    go.className = "primary wide";
    go.type = "button";
    go.append(icon("screen"), document.createTextNode("Share this display"));
    go.disabled = true;
    go.onclick = confirm;
    const no = document.createElement("button");
    no.className = "plain wide gpu-cancel";
    no.type = "button";
    no.textContent = "Cancel";
    no.onclick = cancel;
    dialog.append(head, lead, list, frame, info, go, no);
    dialog.addEventListener("cancel", (e) => {
      e.preventDefault();
      cancel();
    });
    document.body.append(dialog);
    Object.assign(dialog, { lead, list, video, wait, info, go });
    return dialog;
  }

  function showChoices(p) {
    const d = build();
    const engine = prefs.engine;
    const names = {
      nvidia: "NVIDIA NVENC",
      amd: "AMD AMF",
      intel: "Intel Quick Sync",
    };
    d.list.replaceChildren();
    d.go.disabled = true;
    d.video.srcObject = null;
    d.wait.textContent = "Pick a display to preview it here.";
    d.wait.hidden = false;
    if (!p.ffmpeg) {
      d.lead.textContent = p.message || "FFmpeg was not found on this PC.";
      d.info.textContent = "";
    } else if (!p.engines?.[engine]) {
      d.lead.textContent =
        (names[engine] || "This encoder") +
        " is not available on this PC. Choose another engine in Screen quality.";
      d.info.textContent = "";
    } else {
      d.lead.textContent =
        "Your friend sees nothing until you press Share this display. Encoding on " +
        names[engine] +
        ".";
      d.info.textContent = "";
      (p.monitors || []).forEach((m, i) => {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "gpu-display";
        b.setAttribute("role", "radio");
        b.setAttribute("aria-checked", "false");
        const t = document.createElement("b");
        t.textContent = "Display " + (i + 1) + (m.primary ? " · Main" : "");
        const s = document.createElement("small");
        s.textContent =
          m.width + " × " + m.height + (m.hz ? " · " + m.hz + " Hz" : "");
        b.append(icon("screen"), t, s);
        b.onclick = () => choose(i, b);
        d.list.append(b);
      });
      if (!p.monitors?.length) d.lead.textContent = "No display was found.";
    }
    if (!d.open) d.showModal();
  }

  function resetPreview() {
    if (previewCallback !== null)
      dialog.video.cancelVideoFrameCallback(previewCallback);
    previewCallback = null;
    preview?.close();
    preview = null;
    session = 0;
    confirming = false;
    if (dialog) {
      dialog.video.srcObject = null;
      dialog.info.textContent = "";
      dialog.go.disabled = true;
      for (const b of dialog.list.children) b.disabled = false;
    }
  }

  function showPreview(m) {
    if (
      !resolveStart ||
      !dialog?.open ||
      requestedMonitor !== m.monitor ||
      !m.session
    )
      return;
    resetPreview();
    session = m.session;
    dialog.wait.textContent = "Starting the encoder…";
    dialog.wait.hidden = false;
    dialog.info.textContent =
      m.width +
      " × " +
      m.height +
      " · " +
      m.fps +
      " fps · " +
      Math.round(m.bitrate / 1e6) +
      " Mbps" +
      (m.note ? " · " + m.note : "");
    // A new selection or a retry gets a new track. Confirmation is enabled
    // only once this track has actually supplied a picture to the video tag.
    const sink = createSink();
    preview = sink;
    const video = dialog.video;
    video.srcObject = new MediaStream([sink.track()]);
    const ready = () => {
      if (
        preview !== sink ||
        !dialog.open ||
        confirming ||
        session !== m.session
      )
        return;
      previewCallback = null;
      dialog.go.disabled = false;
      dialog.wait.hidden = true;
    };
    if (video.requestVideoFrameCallback)
      previewCallback = video.requestVideoFrameCallback(ready);
    else video.addEventListener("loadeddata", ready, { once: true });
    video.play().catch(() => {});
  }

  function choose(index, button) {
    if (confirming) return;
    resetPreview();
    requestedMonitor = index;
    for (const b of dialog.list.children)
      b.setAttribute("aria-checked", String(b === button));
    dialog.go.disabled = true;
    dialog.wait.textContent = "Starting the encoder…";
    dialog.wait.hidden = false;
    ask("preview", {
      engine: prefs.engine,
      monitor: index,
      resolution: prefs.resolution,
      rate: String(prefs.rate),
    });
  }

  function confirm() {
    if (
      !session ||
      !preview ||
      !dialog.open ||
      dialog.go.disabled ||
      confirming
    )
      return;
    confirming = true;
    for (const b of dialog.list.children) b.disabled = true;
    dialog.go.disabled = true;
    dialog.wait.textContent = "Starting…";
    if (!ask("confirm", { session })) cancel();
  }

  function closeDialog() {
    resetPreview();
    requestedMonitor = null;
    if (dialog?.open) dialog.close();
  }

  function cancel() {
    if (!live) ask("stop");
    closeDialog();
    settle(false);
  }

  function settle(ok) {
    resolveStart?.(ok);
    resolveStart = null;
  }

  // ---------------------------------------------------------------- remote
  function remoteSink() {
    if (!remote) {
      remote = createSink();
      remoteTrack = remote.track();
      refresh?.();
    }
    return remote;
  }
  function endRemote() {
    if (!remote) return;
    remote.close();
    remote = null;
    remoteTrack = null;
    clearInterval(watchdog);
    watchdog = 0;
    refresh?.();
  }

  // ---------------------------------------------------------------- export
  return {
    /** Presenter: probe, pick a display, preview, confirm. Resolves true when live. */
    start() {
      if (live) return Promise.resolve(true);
      settle(false);
      return new Promise((resolve) => {
        resolveStart = resolve;
        build();
        dialog.lead.textContent = "Checking this PC…";
        dialog.list.replaceChildren();
        dialog.go.disabled = true;
        if (!dialog.open) dialog.showModal();
        if (!ask("probe")) {
          closeDialog();
          say("Connect with a friend first.");
          settle(false);
        }
      });
    },
    stop() {
      ask("stop");
      live = false;
      closeDialog();
      settle(false);
      refresh?.();
    },
    close() {
      live = false;
      closeDialog();
      settle(false);
      endRemote();
      remoteSession = null;
      remoteEnded = false;
      stats = null;
    },
    /** Local JSON from Rust: {type:"gpu", kind, ...}. */
    status(m) {
      if (!m || m.type !== "gpu") return;
      switch (m.kind) {
        case "probe":
          probed = m;
          if (resolveStart) showChoices(m);
          break;
        case "preview":
          showPreview(m);
          break;
        case "live":
          if (
            !confirming ||
            !resolveStart ||
            !dialog?.open ||
            m.session !== session
          )
            return;
          live = true;
          closeDialog();
          settle(true);
          refresh?.();
          break;
        case "note":
          say(m.message);
          break;
        case "stats":
          stats = m;
          break;
        case "error":
          if (dialog?.open) {
            resetPreview();
            dialog.wait.textContent = m.message || "The encoder stopped.";
            dialog.wait.hidden = false;
            dialog.go.disabled = true;
          } else say(m.message || "Screen sharing stopped.");
          if (live) {
            live = false;
            refresh?.();
          }
          break;
        case "stopped":
          if (m.message) {
            if (dialog?.open) {
              dialog.wait.textContent = m.message;
              dialog.wait.hidden = false;
              dialog.go.disabled = true;
              resetPreview();
            } else say(m.message);
          }
          if (live) {
            live = false;
            refresh?.();
          }
          break;
      }
    },
    /** Binary [255,254] frames: our preview or the friend's share. */
    receive(buf) {
      const f = parseFrame(buf);
      if (!f) return false;
      if (f.preview) {
        if (!preview || f.session !== session) return false;
        preview.push(f);
        return true;
      }
      // Each image has its own QUIC stream. Late frames can arrive after
      // Stop, or an old end marker after the next share has already started.
      if (f.session !== remoteSession) {
        if (
          remoteSession !== null &&
          ((f.session - remoteSession) & 0xffff) >= 0x8000
        )
          return false;
        remoteSession = f.session;
        remoteEnded = false;
      }
      if (remoteEnded) return false;
      if (f.end) {
        remoteEnded = true;
        endRemote();
        return true;
      }
      lastSeen = performance.now();
      remoteSink().push(f);
      if (!watchdog)
        watchdog = setInterval(() => {
          // Frames stop without an end marker when the link drops.
          if (performance.now() - lastSeen > 6000) endRemote();
        }, 1000);
      return true;
    },
    get local() {
      return live;
    },
    get remote() {
      return remoteTrack;
    },
    /** What the viewer is actually getting: {width,height,fps,mbps,codec} or null. */
    get received() {
      return remote ? remote.telemetry() : null;
    },
    get stats() {
      return {
        sender: stats,
        receiver: remote ? { ...remote.stats } : null,
        probe: probed,
      };
    },
  };
}
