// Streaming transfer of files larger than the legacy 64 MiB limit.
//
// Wire format: every message is one binary frame of at most 512 KiB:
//   [255, 253, 1] + UTF-8 JSON control
//   [255, 253, 2] + 16-byte transfer id + u64 BE offset + file bytes
// The transport carries frames in order on one reliable stream per peer.
// Flow control is end to end: the receiver acknowledges each chunk once it is
// on disk, and the sender keeps at most WINDOW chunks unacknowledged. Memory
// stays bounded on both sides whatever the file size.
//
// Integrity: both sides hash incrementally with SHA-256. The receiver writes
// into the browser's temporary swap file and only commits (close) when its own
// hash equals the sender's; on mismatch or cancel the swap file is discarded.
//
// Consent: nothing is sent before the receiver picks a place to save. After a
// disconnect every sending transfer is held until the sender presses Resume
// (never automatic). A per-transfer key, exchanged in the offer, authenticates
// resume handshakes so a different peer can never continue a transfer.

export const PREFIX0 = 255,
  PREFIX1 = 253,
  CONTROL = 1,
  DATA = 2;
export const MAX_FRAME = 512 * 1024;
export const CHUNK = 256 * 1024;
export const WINDOW = 4;
export const LEGACY_LIMIT = 64 * 1024 * 1024;
const HEAD = 3 + 16 + 8;
const MAX_ACTIVE = 3;
const MAX_OFFERS = 8;
const hexId = /^[0-9a-f]{32}$/;
const hexSha = /^[0-9a-f]{64}$/;

// ---------- SHA-256 that can be fed incrementally and cloned ----------
const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
  0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
  0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
  0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
  0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
  0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
  0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
  0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
  0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);
const W = new Int32Array(64);
export class Sha256 {
  constructor() {
    this.h = new Int32Array([
      0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
      0x1f83d9ab, 0x5be0cd19,
    ]);
    this.buf = new Uint8Array(64);
    this.n = 0;
    this.len = 0;
  }
  clone() {
    const c = new Sha256();
    c.h.set(this.h);
    c.buf.set(this.buf);
    c.n = this.n;
    c.len = this.len;
    return c;
  }
  update(data) {
    let i = 0;
    this.len += data.length;
    if (this.n) {
      const t = Math.min(64 - this.n, data.length);
      this.buf.set(data.subarray(0, t), this.n);
      this.n += t;
      i = t;
      if (this.n < 64) return this;
      this.block(this.buf, 0);
      this.n = 0;
    }
    for (; i + 64 <= data.length; i += 64) this.block(data, i);
    if (i < data.length) {
      this.buf.set(data.subarray(i));
      this.n = data.length - i;
    }
    return this;
  }
  block(d, o) {
    const h = this.h;
    for (let j = 0; j < 16; j++, o += 4)
      W[j] = (d[o] << 24) | (d[o + 1] << 16) | (d[o + 2] << 8) | d[o + 3];
    for (let j = 16; j < 64; j++) {
      const a = W[j - 15],
        b = W[j - 2];
      const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
      const s1 =
        ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
      W[j] = (W[j - 16] + s0 + W[j - 7] + s1) | 0;
    }
    let a = h[0],
      b = h[1],
      c = h[2],
      e4 = h[3],
      e = h[4],
      f = h[5],
      g = h[6],
      hh = h[7];
    for (let j = 0; j < 64; j++) {
      const S1 =
        ((e >>> 6) | (e << 26)) ^
        ((e >>> 11) | (e << 21)) ^
        ((e >>> 25) | (e << 7));
      const t1 = (hh + S1 + ((e & f) ^ (~e & g)) + K[j] + W[j]) | 0;
      const S0 =
        ((a >>> 2) | (a << 30)) ^
        ((a >>> 13) | (a << 19)) ^
        ((a >>> 22) | (a << 10));
      const t2 = (S0 + ((a & b) ^ (a & c) ^ (b & c))) | 0;
      hh = g;
      g = f;
      f = e;
      e = (e4 + t1) | 0;
      e4 = c;
      c = b;
      b = a;
      a = (t1 + t2) | 0;
    }
    h[0] += a;
    h[1] += b;
    h[2] += c;
    h[3] += e4;
    h[4] += e;
    h[5] += f;
    h[6] += g;
    h[7] += hh;
  }
  hex() {
    const c = this.clone(),
      bits = this.len * 8,
      tail = new Uint8Array((this.n < 56 ? 56 : 120) - this.n + 8);
    tail[0] = 0x80;
    const v = new DataView(tail.buffer);
    v.setUint32(tail.length - 8, Math.floor(bits / 4294967296));
    v.setUint32(tail.length - 4, bits >>> 0);
    c.update(tail);
    return Array.from(c.h, (x) => (x >>> 0).toString(16).padStart(8, "0")).join(
      "",
    );
  }
}
const sha = (text) => new Sha256().update(new TextEncoder().encode(text)).hex();
// Proves knowledge of the transfer key and agreement on the prefix, without
// revealing the prefix hash (which would allow SHA-256 length extension).
const proof = (t, label, offset, prefix) =>
  sha(t.key + "|" + label + "|" + t.id + "|" + offset + "|" + prefix);

// ---------- framing ----------
const hexBytes = (hex) =>
  Uint8Array.from(hex.match(/../g), (b) => parseInt(b, 16));
const bytesHex = (u) =>
  Array.from(u, (b) => b.toString(16).padStart(2, "0")).join("");
export function controlFrame(obj) {
  const body = new TextEncoder().encode(JSON.stringify(obj));
  if (body.length + 3 > MAX_FRAME) throw new Error("Control too large");
  const out = new Uint8Array(3 + body.length);
  out.set([PREFIX0, PREFIX1, CONTROL]);
  out.set(body, 3);
  return out;
}
export function dataHead(id, offset) {
  const out = new Uint8Array(HEAD),
    v = new DataView(out.buffer);
  out.set([PREFIX0, PREFIX1, DATA]);
  out.set(hexBytes(id), 3);
  v.setUint32(19, Math.floor(offset / 4294967296));
  v.setUint32(23, offset >>> 0);
  return out;
}
export const isTransfer = (buffer) => {
  const u = new Uint8Array(buffer, 0, Math.min(2, buffer.byteLength));
  return u.length === 2 && u[0] === PREFIX0 && u[1] === PREFIX1;
};
export function parse(buffer) {
  if (
    buffer.byteLength > MAX_FRAME ||
    buffer.byteLength < 4 ||
    !isTransfer(buffer)
  )
    return null;
  const kind = new Uint8Array(buffer, 2, 1)[0];
  if (kind === CONTROL) {
    try {
      const m = JSON.parse(
        new TextDecoder("utf-8", { fatal: true }).decode(
          new Uint8Array(buffer, 3),
        ),
      );
      return m && typeof m === "object" && hexId.test(m.id)
        ? { control: m }
        : null;
    } catch {
      return null;
    }
  }
  if (kind === DATA && buffer.byteLength > HEAD) {
    const v = new DataView(buffer);
    return {
      id: bytesHex(new Uint8Array(buffer, 3, 16)),
      offset: v.getUint32(19) * 4294967296 + v.getUint32(23),
      data: new Uint8Array(buffer, HEAD),
    };
  }
  return null;
}

// ---------- helpers ----------
export const size = (n) =>
  n < 1024
    ? n + " B"
    : n < 1048576
      ? (n / 1024).toFixed(1) + " KiB"
      : n < 1073741824
        ? (n / 1048576).toFixed(1) + " MiB"
        : (n / 1073741824).toFixed(2) + " GiB";
const random = () => bytesHex(crypto.getRandomValues(new Uint8Array(16)));
const okName = (name) =>
  typeof name === "string" &&
  name.trim() &&
  new TextEncoder().encode(name).length <= 512 &&
  name !== "." &&
  name !== ".." &&
  !/[\\/:\x00-\x1f\x7f‪-‮⁦-⁩]/.test(name);
const okSize = (n) => Number.isSafeInteger(n) && n > 0;
const TERMINAL = new Set(["done", "failed", "cancelled"]);
function el(type, text, cls) {
  const e = document.createElement(type);
  if (text != null) e.textContent = text;
  if (cls) e.className = cls;
  return e;
}

/**
 * send(Blob) -> bool, notify(text), paired() -> bool, who(mine) -> name,
 * show(messageNode, filesNode, mine) places a new card twice,
 * onFile(meta, mine) once per verified file, pace() -> 0..3 (optional),
 * timing: test overrides ({ chunk, delays }).
 */
export function createTransfer({
  send,
  notify,
  paired,
  who,
  show,
  onFile,
  contact,
  pace = () => 0,
  timing = {},
}) {
  const chunk = Math.min(timing.chunk || CHUNK, MAX_FRAME - HEAD);
  const delays = timing.delays || [0, 12, 48, 150];
  const list = new Map();
  const stats = { maxInFlight: 0, maxQueued: 0, maxFrame: 0 };
  // Ids of transfers that belong to another call (parked) or were dropped
  // when a new call began. Nothing about them may reach the current peer.
  const silenced = new Set();
  const control = (obj) =>
    !silenced.has(obj.id) && out(new Blob([controlFrame(obj)]));
  function out(blob) {
    stats.maxFrame = Math.max(stats.maxFrame, blob.size);
    return paired() && send(blob);
  }
  const live = () => [...list.values()].filter((t) => !TERMINAL.has(t.state));

  // ----- cards -----
  function card(t) {
    t.contact = contact?.();
    t.nodes = [el("div", null, "xfer"), el("div", null, "xfer")];
    t.nodes[0].dataset.id = t.nodes[1].dataset.id = t.id;
    render(t);
    show(t.nodes[0], t.nodes[1], t.mine);
  }
  function status(t) {
    const peer = who(false);
    const pct = t.size ? Math.floor((t.offset / t.size) * 100) : 0;
    switch (t.state) {
      case "offered":
        return t.mine
          ? "Waiting for " + peer + " to accept"
          : peer + " wants to send this file";
      case "picking":
        return "Choose where to save it…";
      case "checking":
        return "Checking the file before resuming…";
      case "running":
        return (
          pct +
          "% · " +
          size(t.offset) +
          " of " +
          size(t.size) +
          (t.rate ? " · " + size(t.rate) + "/s" : "")
        );
      case "paused":
        return pct + "% · Paused" + (t.localPause ? "" : " by " + peer);
      case "interrupted":
        return (
          pct +
          "% · Interrupted" +
          (t.mine
            ? t.needsFile
              ? " · choose the same file to resume"
              : " · press Resume when ready"
            : " · waiting for " + peer + " to resume")
        );
      case "verifying":
        return "Verifying SHA-256…";
      case "done":
        return (
          (t.mine ? "Sent · Verified by " + peer : "Saved · Verified") +
          " · SHA-256 " +
          t.sha.slice(0, 12) +
          "…"
        );
      case "failed":
        return t.reason || "Transfer failed";
      case "cancelled":
        return t.reason || "Cancelled";
    }
    return "";
  }
  function buttons(t) {
    const b = [];
    const add = (label, cls, fn) => b.push([label, cls, fn]);
    if (!t.mine && t.state === "offered") {
      add("Save…", "primary", () => accept(t));
      add("Decline", "", () => cancel(t, "Declined"));
    } else if (
      t.state === "running" ||
      (t.state === "offered" && t.mine) ||
      t.state === "checking"
    ) {
      if (t.state === "running") add("Pause", "", () => pause(t));
      add("Cancel", "", () => cancel(t, "Cancelled"));
    } else if (t.state === "paused" || t.state === "interrupted") {
      if (t.mine && t.needsFile)
        add("Choose file…", "primary", () => reselect(t));
      else if (t.localPause) add("Resume", "primary", () => resume(t));
      add("Cancel", "", () => cancel(t, "Cancelled"));
    }
    return b;
  }
  function render(t) {
    if (!t.nodes) return;
    t.drawn = performance.now();
    for (const node of t.nodes) {
      const name = el("span", t.name, "xfer-name");
      name.title = t.name;
      const meta = el("small", size(t.size) + " · " + status(t), "xfer-status");
      const bar = el("div", null, "xfer-bar");
      const fill = el("i");
      fill.style.width =
        (t.size ? (t.offset / t.size) * 100 : 0).toFixed(1) + "%";
      bar.append(fill);
      bar.hidden =
        TERMINAL.has(t.state) || t.state === "offered" || t.state === "picking";
      const row = el("div", null, "xfer-actions");
      for (const [label, cls, fn] of buttons(t)) {
        const btn = el("button", label, cls);
        btn.type = "button";
        btn.onclick = fn;
        row.append(btn);
      }
      node.dataset.state = t.state;
      node.dataset.mine = String(t.mine);
      node.replaceChildren(name, meta, bar, row);
    }
  }
  const tick = (t) => performance.now() - (t.drawn || 0) > 120 && render(t);
  function speed(t) {
    const now = performance.now();
    if (!t.mark || now - t.mark.at > 1500) {
      if (t.mark)
        t.rate = ((t.offset - t.mark.offset) * 1000) / (now - t.mark.at);
      t.mark = { at: now, offset: t.offset };
    }
  }
  function finished(t) {
    render(t);
    if (t.state === "done" && !t.reported) {
      t.reported = true;
      onFile?.(
        {
          id: t.id,
          name: t.name,
          size: t.size,
          digest: t.sha,
          type: t.mime || "",
          time: Date.now(),
          large: true,
        },
        t.mine,
      );
    }
    t.writable = t.file = t.hash = t.snaps = null;
  }

  // ----- sender -----
  function start(file) {
    if (!paired())
      return (notify("Connect with a friend to send files."), null);
    if (!okName(file.name))
      return (notify("Rename this file before sending."), null);
    if (!okSize(file.size)) return (notify("This file is empty."), null);
    if (live().filter((t) => t.mine).length >= MAX_ACTIVE)
      return (notify("Wait for a large file to finish first."), null);
    const t = {
      id: random(),
      key: random(),
      mine: true,
      name: file.name,
      size: file.size,
      mime: String(file.type || "").slice(0, 100),
      modified: file.lastModified || 0,
      file,
      state: "offered",
      offset: 0,
      sent: 0,
      gen: 0,
    };
    list.set(t.id, t);
    const offer = {
      t: "offer",
      v: 1,
      id: t.id,
      key: t.key,
      name: t.name,
      size: t.size,
      mime: t.mime,
    };
    if (!control(offer)) {
      list.delete(t.id);
      return (notify("File could not be sent."), null);
    }
    card(t);
    return t.id;
  }
  async function prefixState(t, offset) {
    if (offset === 0) return new Sha256();
    const snap = t.snaps?.get(offset);
    if (snap) return snap.clone();
    if (!t.file) return null;
    // Re-selected file or lost snapshots: hash the prefix again from disk.
    t.state = "checking";
    render(t);
    const h = new Sha256();
    for (let at = 0; at < offset; at += 4 * 1048576) {
      const part = new Uint8Array(
        await t.file
          .slice(at, Math.min(offset, at + 4 * 1048576))
          .arrayBuffer(),
      );
      h.update(part);
    }
    return h;
  }
  async function onWant(t, m) {
    if (!Number.isSafeInteger(m.offset) || m.offset < 0 || m.offset > t.size)
      return cancel(t, "Resume point did not match", "mismatch");
    t.remotePause = false;
    if (t.localPause || t.needsFile) {
      control({ t: "pause", id: t.id });
      return render(t);
    }
    const gen = ++t.gen;
    let h;
    try {
      h = await prefixState(t, m.offset);
    } catch {
      h = null;
    }
    if (gen !== t.gen || TERMINAL.has(t.state)) return;
    if (!h) {
      t.needsFile = true;
      t.state = "interrupted";
      t.localPause = true;
      return render(t);
    }
    const prefix = h.hex();
    if (m.proof !== proof(t, "want", m.offset, prefix))
      return cancel(t, "Resume check failed: the file differs", "mismatch");
    t.offset = t.sent = m.offset;
    t.hash = h;
    t.snaps = new Map([[m.offset, h.clone()]]);
    t.sha = null;
    t.state = "running";
    control({
      t: "go",
      id: t.id,
      offset: m.offset,
      proof: proof(t, "go", m.offset, prefix),
    });
    render(t);
    pump(t, gen);
  }
  async function pump(t, gen) {
    while (
      gen === t.gen &&
      t.state === "running" &&
      t.sent < t.size &&
      !silenced.has(t.id)
    ) {
      const windowSize = pace() >= 2 ? 1 : pace() === 1 ? 2 : WINDOW;
      if (t.sent - t.offset >= windowSize * chunk) return; // ack restarts us
      const at = t.sent,
        end = Math.min(t.size, at + chunk);
      let data;
      try {
        data = new Uint8Array(await t.file.slice(at, end).arrayBuffer());
        if (data.length !== end - at) throw new Error("short read");
      } catch {
        if (gen !== t.gen) return;
        t.gen++;
        t.needsFile = true;
        t.localPause = true;
        t.state = "interrupted";
        control({ t: "pause", id: t.id });
        notify(
          "Could not read " + t.name + ". Choose the file again to resume.",
        );
        return render(t);
      }
      if (gen !== t.gen || t.state !== "running" || t.sent !== at) return;
      t.hash.update(data);
      t.sent = end;
      t.snaps.set(end, t.hash.clone());
      stats.maxInFlight = Math.max(
        stats.maxInFlight,
        Math.ceil((t.sent - t.offset) / chunk),
      );
      if (!out(new Blob([dataHead(t.id, at), data]))) return interruptOne(t);
      if (t.sent === t.size) {
        t.sha = t.hash.hex();
        control({ t: "end", id: t.id, sha: t.sha });
      }
      const ms = delays[Math.min(3, pace() | 0)] || 0;
      if (ms) await new Promise((r) => setTimeout(r, ms));
    }
  }
  function onAck(t, m) {
    if (
      !Number.isSafeInteger(m.offset) ||
      m.offset <= t.offset ||
      m.offset > t.sent
    )
      return;
    for (const k of t.snaps.keys()) if (k < m.offset) t.snaps.delete(k);
    t.offset = m.offset;
    speed(t);
    tick(t);
    if (t.state === "running") pump(t, t.gen);
  }
  function reselect(t) {
    const input = el("input");
    input.type = "file";
    input.onchange = () => {
      const f = input.files[0];
      if (!f) return;
      if (f.size !== t.size || f.name !== t.name)
        return notify(
          "Choose " + t.name + " (" + size(t.size) + ") to resume.",
        );
      t.file = f;
      t.snaps = new Map();
      t.needsFile = false;
      resume(t);
    };
    input.click();
  }

  // ----- receiver -----
  function onOffer(m) {
    if (list.has(m.id)) return;
    if (!okName(m.name) || !okSize(m.size) || !hexId.test(m.key) || m.v !== 1)
      return;
    if (live().filter((t) => !t.mine).length >= MAX_OFFERS)
      return control({ t: "cancel", id: m.id, reason: "busy" });
    const t = {
      id: m.id,
      key: m.key,
      mine: false,
      name: m.name,
      size: m.size,
      mime: typeof m.mime === "string" ? m.mime.slice(0, 100) : "",
      state: "offered",
      offset: 0,
      expect: 0,
      queue: Promise.resolve(),
      queued: 0,
    };
    list.set(t.id, t);
    card(t);
  }
  async function accept(t) {
    if (t.state !== "offered") return;
    if (!paired()) return notify("Connect with " + who(false) + " first.");
    if (typeof window.showSaveFilePicker !== "function")
      return notify(
        "This browser cannot save large files directly. Use Microsoft Edge or Chrome.",
      );
    t.state = "picking";
    render(t);
    try {
      const handle = await window.showSaveFilePicker({ suggestedName: t.name });
      t.writable = await handle.createWritable();
      t.handle = handle;
    } catch (e) {
      if (t.state === "picking") t.state = "offered";
      if (e?.name !== "AbortError")
        notify("Could not open that location for writing.");
      return render(t);
    }
    if (t.state !== "picking" || t.parked || !list.has(t.id)) {
      // Cancelled, or a new call began while the picker was open.
      t.writable.abort().catch(() => {});
      t.writable = null;
      if (t.state === "picking") t.state = "offered";
      return render(t);
    }
    t.hash = new Sha256();
    t.state = "running";
    want(t);
    render(t);
  }
  async function want(t) {
    t.authorized = false;
    await t.queue; // let earlier chunks reach the disk first
    if (TERMINAL.has(t.state) || t.localPause) return;
    if (!paired()) return;
    control({
      t: "want",
      id: t.id,
      offset: t.offset,
      proof: proof(t, "want", t.offset, t.hash.hex()),
    });
  }
  function onGo(t, m) {
    if (
      !t.writable ||
      m.offset !== t.offset ||
      m.proof !== proof(t, "go", m.offset, t.hash.hex())
    )
      return cancel(t, "Resume check failed", "mismatch");
    t.authorized = true;
    t.expect = m.offset;
    t.claimed = null;
    t.remotePause = false;
    t.state = t.localPause ? "paused" : "running";
    render(t);
  }
  function onData(t, f) {
    // Chunks that were in flight when a resume handshake started are stale:
    // the sender rewinds to the offset we ask for, so drop them quietly.
    if (!t.authorized) return;
    if (f.offset !== t.expect || t.expect + f.data.length > t.size)
      return cancel(t, "Transfer out of order", "order");
    t.expect += f.data.length;
    // Copy out of the transport buffer only as long as needed for one write.
    const data = f.data,
      at = f.offset;
    t.queued += data.length;
    stats.maxQueued = Math.max(stats.maxQueued, t.queued);
    if (t.queued > (WINDOW + 1) * chunk)
      return cancel(t, "Sender ignored flow control", "flow");
    t.queue = t.queue.then(async () => {
      if (!t.writable) return;
      try {
        await t.writable.write({ type: "write", position: at, data });
      } catch {
        return cancel(t, "Could not write to disk (is it full?)", "disk");
      }
      t.queued -= data.length;
      t.hash.update(data);
      t.offset = at + data.length;
      speed(t);
      tick(t);
      control({ t: "ack", id: t.id, offset: t.offset });
      if (t.offset === t.size && t.claimed) await verify(t);
    });
  }
  async function onEnd(t, m) {
    if (!t.authorized) return;
    if (!hexSha.test(m.sha)) return cancel(t, "Invalid checksum", "order");
    t.claimed = m.sha;
    await t.queue;
    if (
      t.offset === t.size &&
      t.state !== "verifying" &&
      !TERMINAL.has(t.state)
    )
      await verify(t);
  }
  async function verify(t) {
    if (t.state === "verifying" || TERMINAL.has(t.state)) return;
    t.state = "verifying";
    render(t);
    const digest = t.hash.hex();
    const ok = digest === t.claimed;
    try {
      if (ok) await t.writable.close();
      else await t.writable.abort();
    } catch {
      t.state = "failed";
      t.reason = "Could not finish writing the file";
      control({ t: "done", id: t.id, ok: false, sha: digest });
      return finished(t);
    }
    t.sha = digest;
    t.state = ok ? "done" : "failed";
    if (!ok)
      t.reason =
        "Verification failed: SHA-256 did not match. Nothing was saved.";
    control({ t: "done", id: t.id, ok, sha: digest });
    finished(t);
  }

  // ----- both sides -----
  function pause(t) {
    if (t.state !== "running") return;
    t.localPause = true;
    t.state = "paused";
    if (t.mine) t.gen++;
    control({ t: "pause", id: t.id });
    render(t);
  }
  function resume(t) {
    if (!["paused", "interrupted"].includes(t.state)) return;
    if (!paired()) return notify("Connect with " + who(false) + " to resume.");
    t.localPause = false;
    if (t.mine) {
      // Never accepted yet: just wait for the receiver's Save… again.
      t.state = t.snaps ? "paused" : "offered"; // paused until the receiver says where to continue
      t.remotePause = false;
      control({ t: "resume", id: t.id });
    } else {
      t.state = t.remotePause ? "paused" : "running";
      if (!t.remotePause) want(t);
    }
    render(t);
  }
  function cancel(t, reason, code = "cancel") {
    if (TERMINAL.has(t.state)) return;
    t.gen = (t.gen || 0) + 1;
    t.state = code === "cancel" ? "cancelled" : "failed";
    t.reason = reason;
    t.writable?.abort().catch(() => {});
    control({
      t: "cancel",
      id: t.id,
      reason: code === "cancel" && reason === "Declined" ? "declined" : code,
    });
    finished(t);
  }
  function onRemote(t, m) {
    switch (m.t) {
      case "pause":
        t.remotePause = true;
        if (t.mine) t.gen++;
        if (t.state === "running") t.state = "paused";
        return render(t);
      case "resume":
        if (t.mine) return;
        t.remotePause = false;
        if (t.state === "interrupted" || t.state === "paused")
          t.state = t.localPause ? "paused" : "running";
        if (t.writable && !t.localPause) want(t);
        return render(t);
      case "cancel": {
        const why = {
          declined: who(false) + " declined",
          mismatch: "Resume check failed",
          unknown: who(false) + " no longer has this transfer",
        }[m.reason];
        t.gen = (t.gen || 0) + 1;
        t.state =
          m.reason === "cancel" || m.reason === "declined"
            ? "cancelled"
            : "failed";
        t.reason =
          why ||
          (t.state === "cancelled"
            ? "Cancelled by " + who(false)
            : "Stopped by " + who(false));
        t.writable?.abort().catch(() => {});
        return finished(t);
      }
    }
    if (t.mine) {
      if (m.t === "want") return onWant(t, m);
      if (m.t === "ack") return onAck(t, m);
      if (m.t === "done") {
        if (!t.sha || m.sha !== t.sha) {
          t.state = "failed";
          t.reason = "Verification failed on " + who(false) + "'s side";
        } else t.state = m.ok ? "done" : "failed";
        if (t.state === "failed" && !t.reason) t.reason = "Verification failed";
        return finished(t);
      }
    } else {
      if (m.t === "go") return onGo(t, m);
      if (m.t === "end") return onEnd(t, m);
    }
  }
  function receive(buffer) {
    const f = parse(buffer);
    if (!f) return;
    if (f.control) {
      const m = f.control,
        t = list.get(m.id);
      if (m.t === "offer") return onOffer(m);
      if (t?.parked) return;
      if (!t) {
        if (m.t === "resume" || m.t === "want")
          control({ t: "cancel", id: m.id, reason: "unknown" });
        return;
      }
      if (TERMINAL.has(t.state)) return;
      // Saved mid-call: from now on the transfer belongs to that friend.
      if (!t.contact) t.contact = contact?.() || null;
      return onRemote(t, m);
    }
    const t = list.get(f.id);
    if (t && !t.mine && !t.parked && !TERMINAL.has(t.state)) onData(t, f);
  }
  // Connection lost: hold every transfer. Senders wait for a click to resume.
  function interruptOne(t) {
    if (TERMINAL.has(t.state)) return;
    if (t.mine) {
      t.gen++;
      t.localPause = true;
    } else {
      t.authorized = false;
      if (t.state === "offered" || t.state === "picking") return render(t);
      t.remotePause = true;
    }
    t.state = "interrupted";
    render(t);
  }
  function interrupt() {
    live().forEach(interruptOne);
  }
  // Called when a new call begins (after the chat lists were cleared).
  // - Transfers with the saved friend now on the call come back, still on hold.
  // - Transfers with another saved friend are parked: hidden, silent, ignored
  //   until that friend calls again.
  // - Transfers with unsaved callers (or when no contact getter is given) end
  //   locally: the partial file is discarded and nothing is sent to anyone.
  function restore() {
    const now = contact?.() || null;
    for (const t of [...list.values()]) {
      if (TERMINAL.has(t.state)) {
        list.delete(t.id);
        continue;
      }
      interruptOne(t); // never resumes by itself, whoever is on the call
      if (t.contact && now && t.contact === now) {
        t.parked = false;
        silenced.delete(t.id);
        render(t);
        show(t.nodes[0], t.nodes[1], t.mine);
      } else if (t.contact) {
        t.parked = true;
        silenced.add(t.id);
        t.nodes.forEach((n) => n.remove());
      } else {
        silenced.add(t.id);
        t.gen = (t.gen || 0) + 1;
        t.state = "cancelled";
        t.writable?.abort().catch(() => {});
        t.writable = t.file = t.hash = t.snaps = null;
        t.nodes.forEach((n) => n.remove());
        list.delete(t.id);
      }
    }
    if (silenced.size > 1000)
      for (const id of silenced) if (!list.has(id)) silenced.delete(id);
  }
  return {
    start,
    receive,
    interrupt,
    restore,
    stats,
    get transfers() {
      return [...list.values()];
    },
    _act: { pause, resume, cancel, accept, reselect },
  };
}
