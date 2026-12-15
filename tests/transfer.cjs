/** Large-file streaming checks (web/transfer.js + web/chat.js). Node + local
 * Edge, no network, no Rust process, nothing spent.
 *
 * 1. Node: incremental SHA-256 against node:crypto, frame encode/parse.
 * 2. Edge, one page, two engines wired back to back through an in-page
 *    transport that preserves order (like the dedicated Iroh stream). The save
 *    picker is replaced by a real on-disk OPFS file handle, so writes,
 *    swap-file commit and abort are the browser's real ones.
 *    Scenarios: consent gate, pause/resume (both sides), disconnect with no
 *    automatic resend, resume, receiver verified hash = source hash, tampered
 *    byte -> nothing committed, unreadable file -> re-select and prefix
 *    re-hash, decline, cancel, a different peer cannot resume.
 * 3. Edge, real index.html + chat.js (app.js replaced by a stub): legacy
 *    small-file path, onMessage, message() node, onFile once, card restore.
 *
 *   node tests/transfer.cjs        (SIZE_MIB=160 default, BROWSER_EXE optional)
 */
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const WEB = path.join(__dirname, "..", "web");
const OUT = path.join(__dirname, "..", "checks");
const EDGE =
  process.env.BROWSER_EXE ||
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const SIZE_MIB = Number(process.env.SIZE_MIB || 160);
const step = (s) => console.log("•", s);

const HARNESS = `<!doctype html><html data-theme="dark"><head><meta charset="utf-8">
<link rel="stylesheet" href="/app.css"><link rel="stylesheet" href="/transfer.css">
<style>body{display:grid;grid-template-columns:1fr 1fr;gap:20px;padding:20px;background:var(--bg);color:var(--ink);overflow:auto;height:auto}
.col{background:var(--surface);border:1px solid var(--line);border-radius:21px;padding:16px;display:grid;gap:10px;align-content:start}</style>
</head><body><div class="col" id="A"><b>Sender</b></div><div class="col" id="B"><b>Receiver</b></div>
<script type="module">
import * as T from "/transfer.js";
window.T = T;
const dir = await navigator.storage.getDirectory();
window.dir = dir;
window.makeWorld = (opts = {}) => {
  const w = { up: true, log: [], files: [], tamper: -1, dataBeforeAccept: 0 };
  const lanes = {};
  const mk = (name, col, peer) => {
    lanes[name] = Promise.resolve();
    const e = T.createTransfer({
      send(blob) {
        if (!w.up) return false;
        const lane = name;
        lanes[lane] = lanes[lane].then(async () => {
          let buf = await blob.arrayBuffer();
          const f = T.parse(buf);
          w.log.push({ from: name, size: buf.byteLength, kind: f?.control ? f.control.t : "data" });
          if (!f?.control && w.tamper >= 0 && w.dataCount === w.tamper) {
            const u = new Uint8Array(buf); u[u.length - 1] ^= 1;
          }
          if (!f?.control) w.dataCount = (w.dataCount || 0) + 1;
          if (w.up) w[peer()].receive(buf);
        });
        return true;
      },
      notify: (t) => w.log.push({ notify: t }),
      paired: () => w.up,
      who: (mine) => (mine ? "You" : name === "a" ? "Bo" : "Ana"),
      show(m, f) { document.getElementById(col).append(m); },
      onFile: (meta, mine) => w.files.push({ who: name, meta, mine }),
      timing: opts.timing,
      contact: () => (w.contact ? (w.contact[name] ?? null) : null),
    });
    return e;
  };
  w.a = mk("a", "A", () => "b");
  w.b = mk("b", "B", () => "a");
  w.lanes = lanes;
  w.mk = mk;
  return w;
};
window.randomFile = (mib, name) => {
  const parts = [];
  for (let i = 0; i < mib * 16; i++) {
    const u = new Uint8Array(65536);
    crypto.getRandomValues(u);
    parts.push(u);
  }
  const extra = new Uint8Array(12345); crypto.getRandomValues(extra); parts.push(extra);
  return new File(parts, name, { type: "application/octet-stream", lastModified: 1 });
};
window.hex = async (blob) => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", await blob.arrayBuffer())), b => b.toString(16).padStart(2, "0")).join("");
window.picker = (name) => (window.showSaveFilePicker = async () => dir.getFileHandle(name, { create: true }));
window.until = async (fn, ms = 60000) => { const t0 = performance.now(); while (!fn()) { if (performance.now() - t0 > ms) throw new Error("timeout " + fn); await new Promise(r => setTimeout(r, 20)); } };
window.ready = true;
</script></body></html>`;

const STUB = `import { createChat } from "./chat.js";
const l = document.createElement("link"); l.rel = "stylesheet"; l.href = "/transfer.css"; document.head.append(l);
window.sent = []; window.texts = []; window.filesSeen = []; window.keep = false; window.isPaired = true;
window.chat = createChat({
  send: (d) => (window.sent.push(d), window.isPaired),
  notify: (t) => window.sent.push({ notify: t }),
  paired: () => window.isPaired,
  who: (mine) => (mine ? "You" : "Bo"),
  panel: () => {},
  onMessage: (text) => { window.texts.push(text); window.chat.message(text, true); return window.keep ? false : undefined; },
  onFile: (meta, mine) => window.filesSeen.push({ meta, mine }),
  contact: () => window.contactId ?? null,
});
window.ready = true;`;

function serve() {
  const types = {
    ".js": "text/javascript",
    ".css": "text/css",
    ".html": "text/html",
    ".svg": "image/svg+xml",
    ".png": "image/png",
  };
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://x").pathname;
    if (url === "/harness")
      return res.writeHead(200, { "content-type": "text/html" }).end(HARNESS);
    if (url === "/app.js")
      return res
        .writeHead(200, { "content-type": "text/javascript" })
        .end(STUB);
    const file = path.join(WEB, url === "/" ? "index.html" : url.slice(1));
    if (!file.startsWith(WEB) || !fs.existsSync(file))
      return res.writeHead(404).end();
    res.writeHead(200, {
      "content-type": types[path.extname(file)] || "application/octet-stream",
    });
    fs.createReadStream(file).pipe(res);
  });
  return new Promise((r) => server.listen(0, "127.0.0.1", () => r(server)));
}

async function nodeChecks() {
  const T = await import(pathToFileURL(path.join(WEB, "transfer.js")).href);
  for (const n of [0, 1, 55, 56, 63, 64, 65, 119, 120, 1000, 100000, 1048577]) {
    const data = crypto.randomBytes(n);
    const want = crypto.createHash("sha256").update(data).digest("hex");
    assert.equal(new T.Sha256().update(data).hex(), want, "sha " + n);
    const h = new T.Sha256();
    for (let i = 0; i < n;) {
      const k = Math.min(n - i, 1 + Math.floor(Math.random() * 200));
      h.update(data.subarray(i, i + k));
      i += k;
      if (Math.random() < 0.05) h.clone().hex(); // finalising a clone must not disturb h
    }
    assert.equal(h.hex(), want, "chunked sha " + n);
  }
  const big = crypto.randomBytes(64 * 1048576);
  let t0 = performance.now();
  const h = new T.Sha256();
  for (let i = 0; i < big.length; i += 262144)
    h.update(big.subarray(i, i + 262144));
  assert.equal(h.hex(), crypto.createHash("sha256").update(big).digest("hex"));
  const mbps = 64 / ((performance.now() - t0) / 1000);
  step(
    `SHA-256 matches node:crypto on 12 lengths incl. block edges, chunked + cloned; JS speed ${mbps.toFixed(0)} MiB/s`,
  );
  const head = T.dataHead("00112233445566778899aabbccddeeff", 2 ** 40 + 5);
  const frame = new Uint8Array(head.length + 3);
  frame.set(head);
  frame.set([7, 8, 9], head.length);
  const p = T.parse(frame.buffer);
  assert.equal(p.id, "00112233445566778899aabbccddeeff");
  assert.equal(p.offset, 2 ** 40 + 5);
  assert.deepEqual([...p.data], [7, 8, 9]);
  const c = T.controlFrame({
    t: "ack",
    id: "00112233445566778899aabbccddeeff",
    offset: 1,
  });
  assert.deepEqual([...c.slice(0, 3)], [255, 253, 1]);
  assert.equal(T.parse(c.buffer).control.t, "ack");
  assert.equal(T.parse(new Uint8Array([255, 253, 1, 123]).buffer), null);
  assert.equal(T.parse(new Uint8Array(512 * 1024 + 1).fill(255).buffer), null);
  assert.equal(
    T.parse(new Uint8Array([0, 5, 97]).buffer),
    null,
    "legacy frame not claimed",
  );
  assert.ok(T.CHUNK + 27 <= T.MAX_FRAME && T.WINDOW <= 4);
  step(
    "Frames: [255,253,1]+JSON, [255,253,2]+id+u64 offset+bytes; >512 KiB, bad JSON and legacy frames rejected",
  );
}

async function harness(page) {
  await page.goto(base + "/harness");
  await page.waitForFunction(() => window.ready);
  page.on(
    "console",
    (m) => m.type() === "error" && console.log("  [page]", m.text()),
  );

  // ---- main scenario ----
  const r = await page.evaluate(async (mib) => {
    const w = makeWorld();
    window.w1 = w;
    const file = randomFile(mib, "Holiday film.mkv");
    const want = await hex(file);
    picker("big.bin");
    const id = w.a.start(file);
    await until(() => w.b.transfers.length === 1);
    await new Promise((r) => setTimeout(r, 400));
    const before = w.log.filter((l) => l.kind === "data").length;
    const tb = w.b.transfers[0],
      ta = w.a.transfers[0];
    w.b._act.accept(tb);
    await until(() => tb.offset > file.size * 0.2);
    w.a._act.pause(ta); // sender pause
    await new Promise((r) => setTimeout(r, 300));
    const p1 = tb.offset;
    await new Promise((r) => setTimeout(r, 400));
    const pausedStill =
      tb.offset === p1 && ta.state === "paused" && tb.state === "paused";
    w.a._act.resume(ta);
    await until(() => tb.offset > file.size * 0.4);
    w.b._act.pause(tb); // receiver pause
    await new Promise((r) => setTimeout(r, 300));
    const p2 = tb.offset;
    await new Promise((r) => setTimeout(r, 300));
    const rpaused = tb.offset === p2 && ta.state === "paused";
    w.b._act.resume(tb);
    await until(() => tb.offset > file.size * 0.6);
    // connection drop mid-flight
    w.up = false;
    w.a.interrupt();
    w.b.interrupt();
    await Promise.all(Object.values(w.lanes));
    const dropped = { a: ta.state, b: tb.state, at: tb.offset };
    w.up = true; // "reconnected to the same peer"
    const n0 = w.log.length;
    await new Promise((r) => setTimeout(r, 800));
    const autoSent = w.log.slice(n0).filter((l) => l.kind === "data").length;
    w.a._act.resume(ta);
    await until(() => ta.state === "done" && tb.state === "done", 120000);
    const handle = await dir.getFileHandle("big.bin");
    const disk = await handle.getFile();
    const got = await hex(disk);
    return {
      size: file.size,
      want,
      got,
      diskSize: disk.size,
      before,
      pausedStill,
      rpaused,
      dropped,
      autoSent,
      statsA: w.a.stats,
      statsB: w.b.stats,
      files: w.files.map((f) => [f.who, f.mine, f.meta.digest, f.meta.large]),
      maxLog: Math.max(...w.log.filter((l) => l.size).map((l) => l.size)),
      shaA: ta.sha,
      id,
      nodeCount: document.querySelectorAll(".xfer").length,
    };
  }, SIZE_MIB);
  assert.equal(r.before, 0, "no data before the receiver chose where to save");
  step(
    `Consent: offer shown, 0 data frames sent before Save… (${(r.size / 1048576).toFixed(1)} MiB file)`,
  );
  assert.ok(r.pausedStill, "sender pause stops data");
  assert.ok(r.rpaused, "receiver pause stops data");
  step(
    "Pause/resume from sender and from receiver: offset frozen while paused",
  );
  assert.equal(r.dropped.a, "interrupted");
  assert.equal(r.dropped.b, "interrupted");
  assert.equal(r.autoSent, 0, "nothing sent automatically after reconnect");
  step(
    `Disconnect at ${(r.dropped.at / 1048576).toFixed(0)} MiB: both interrupted; 0 data frames in 800 ms after reconnect until sender pressed Resume`,
  );
  assert.equal(r.got, r.want);
  assert.equal(r.diskSize, r.size);
  assert.equal(r.shaA, r.want);
  step(
    `On-disk file SHA-256 (WebCrypto) = source = sender's streamed hash: ${r.want}`,
  );
  assert.ok(r.statsA.maxInFlight <= 4, "window");
  assert.ok(r.statsB.maxQueued <= 4 * 262144, "receiver queue bounded");
  assert.ok(r.maxLog <= 512 * 1024 && r.statsA.maxFrame <= 512 * 1024);
  step(
    `Bounded: max ${r.statsA.maxInFlight} chunks unacked (limit 4), receiver queue max ${(r.statsB.maxQueued / 1024).toFixed(0)} KiB, largest frame ${r.maxLog} B (limit 524288)`,
  );
  assert.deepEqual(r.files.map((f) => f.slice(0, 2)).sort(), [
    ["a", true],
    ["b", false],
  ]);
  assert.ok(r.files.every((f) => f[2] === r.want && f[3] === true));
  step("onFile called exactly once per side with verified digest");
  await page.screenshot({
    path: path.join(OUT, "transfer-done-dark.png"),
    fullPage: true,
  });

  // ---- tamper ----
  const t = await page.evaluate(async () => {
    document.getElementById("A").replaceChildren();
    document.getElementById("B").replaceChildren();
    const w = makeWorld();
    w.tamper = 3;
    picker("tampered.bin");
    const file = randomFile(3, "notes.zip");
    w.a.start(file);
    await until(() => w.b.transfers.length);
    await w.b._act.accept(w.b.transfers[0]);
    await until(
      () =>
        ["done", "failed"].includes(w.b.transfers[0].state) &&
        ["done", "failed"].includes(w.a.transfers[0].state),
    );
    const disk = await (await dir.getFileHandle("tampered.bin")).getFile();
    return {
      a: w.a.transfers[0].state,
      b: w.b.transfers[0].state,
      reason: w.b.transfers[0].reason,
      disk: disk.size,
      files: w.files.length,
    };
  });
  assert.deepEqual([t.a, t.b, t.disk, t.files], ["failed", "failed", 0, 0]);
  step(
    `Flipped 1 bit in chunk 4: receiver "${t.reason}", on-disk file stays 0 bytes, sender shows failed, onFile not called`,
  );

  // ---- unreadable file -> re-select, prefix re-hash ----
  const s = await page.evaluate(async () => {
    const w = makeWorld();
    picker("reselect.bin");
    const file = randomFile(70, "dataset.csv");
    const want = await hex(file);
    w.a.start(file);
    await until(() => w.b.transfers.length);
    const ta = w.a.transfers[0],
      tb = w.b.transfers[0];
    w.b._act.accept(tb);
    await until(() => tb.offset > file.size / 3);
    ta.file = {
      slice: () => ({
        arrayBuffer: () => Promise.reject(new Error("NotReadableError")),
      }),
    };
    await until(() => ta.needsFile && ta.state === "interrupted");
    const stuck = tb.offset;
    ta.file = file; // what reselect() does after the user picks the same file
    ta.snaps = new Map();
    ta.needsFile = false;
    w.a._act.resume(ta);
    await until(() => ta.state === "done" && tb.state === "done", 60000);
    const got = await hex(
      await (await dir.getFileHandle("reselect.bin")).getFile(),
    );
    return { want, got, stuck, size: file.size };
  });
  assert.equal(s.got, s.want);
  step(
    `Unreadable source at ${(s.stuck / 1048576).toFixed(0)} MiB -> "choose the same file" -> prefix re-hashed, resumed, verified`,
  );

  // ---- decline, cancel, foreign peer ----
  const d = await page.evaluate(async () => {
    const w = makeWorld();
    const f = randomFile(65, "a.iso");
    w.a.start(f);
    await until(() => w.b.transfers.length);
    w.b._act.cancel(w.b.transfers[0], "Declined");
    await until(() => w.a.transfers[0].state !== "offered");
    const declined = [w.a.transfers[0].state, w.a.transfers[0].reason];
    picker("cancel.bin");
    w.a.start(f);
    await until(() => w.b.transfers.length === 2);
    const tb = w.b.transfers[1],
      ta = w.a.transfers[1];
    w.b._act.accept(tb);
    await until(() => tb.offset > 4 * 262144);
    w.b._act.cancel(tb, "Cancelled");
    await until(() => ta.state === "cancelled");
    await new Promise((r) => setTimeout(r, 200));
    const disk = (await (await dir.getFileHandle("cancel.bin")).getFile()).size;
    // a different peer: sender resumes an interrupted transfer against a fresh engine
    picker("foreign.bin");
    w.a.start(f);
    await until(() => w.b.transfers.length === 3);
    const tb3 = w.b.transfers[2],
      ta3 = w.a.transfers[2];
    w.b._act.accept(tb3);
    await until(() => tb3.offset > 2 * 262144);
    w.up = false;
    w.a.interrupt();
    w.b.interrupt();
    await Promise.all(Object.values(w.lanes));
    w.b = w.mk("b", "B", () => "a"); // new peer, no state
    w.up = true;
    w.a._act.resume(ta3);
    await until(() => ta3.state === "failed");
    return {
      declined,
      cancelled: [ta.state, tb.state],
      disk,
      foreign: ta3.reason,
      foreignGotData: w.b.transfers.length,
    };
  });
  assert.equal(d.declined[0], "cancelled");
  assert.deepEqual(d.cancelled, ["cancelled", "cancelled"]);
  assert.equal(d.disk, 0);
  assert.equal(d.foreignGotData, 0);
  step(
    `Decline -> sender "${d.declined[1]}"; receiver cancel mid-stream -> both cancelled, nothing committed; different peer -> "${d.foreign}", no data`,
  );
  await page.screenshot({
    path: path.join(OUT, "transfer-states-dark.png"),
    fullPage: true,
  });
  await page.evaluate(() => (document.documentElement.dataset.theme = "light"));
  await page.screenshot({
    path: path.join(OUT, "transfer-states-light.png"),
    fullPage: true,
  });
}

async function newCall(page) {
  await page.goto(base + "/harness");
  await page.waitForFunction(() => window.ready);
  const r = await page.evaluate(async () => {
    const quiet = (ms) => new Promise((r) => setTimeout(r, ms));
    const visible = (col, text) =>
      [...document.querySelectorAll("#" + col + " .xfer")].some((n) =>
        n.textContent.includes(text),
      );
    const fromA = (n0) =>
      w.log.slice(n0).filter((l) => l.from === "a" && l.size).length;
    // Saved friends: Ana (a) sends to Bo (b).
    const w = makeWorld();
    w.contact = { a: "friend-bo", b: "friend-ana" };
    picker("secret.bin");
    const file = randomFile(70, "Secret plans.pdf");
    const want = await hex(file);
    w.a.start(file);
    await until(() => w.b.transfers.length);
    const ta = w.a.transfers[0],
      bo = w.b,
      tb = bo.transfers[0];
    w.b._act.accept(tb);
    await until(() => tb.offset > file.size * 0.2);
    w.up = false;
    w.a.interrupt();
    bo.interrupt();
    await Promise.all(Object.values(w.lanes));
    // Ana's next call is with Cy, a different saved friend; Bo is with Di.
    const cy = w.mk("c", "B", () => "a");
    w.b = cy;
    w.contact.a = "friend-cy";
    w.contact.b = "friend-di";
    w.up = true;
    let n0 = w.log.length;
    w.a.restore();
    bo.restore();
    const hidden =
      !visible("A", "Secret plans") &&
      !visible("B", "Secret plans") &&
      ta.parked &&
      tb.parked;
    // Worst case: Cy somehow knows the id and asks for data.
    w.a.receive(
      T.controlFrame({ t: "want", id: ta.id, offset: 0, proof: "0".repeat(64) })
        .buffer,
    );
    w.a.receive(T.controlFrame({ t: "resume", id: ta.id }).buffer);
    await quiet(600);
    await Promise.all(Object.values(w.lanes));
    const leaked = fromA(n0) + w.log.slice(n0).filter((l) => l.notify).length;
    const heldA = ta.state,
      heldB = tb.state;
    // Bo calls Ana again: cards come back, still on hold until Ana presses Resume.
    w.up = false;
    w.b = bo;
    w.contact = { a: "friend-bo", b: "friend-ana" };
    w.up = true;
    w.a.restore();
    bo.restore();
    const back = visible("A", "Secret plans") && visible("B", "Secret plans");
    n0 = w.log.length;
    await quiet(600);
    const auto = w.log.slice(n0).filter((l) => l.size).length;
    w.a._act.resume(ta);
    await until(() => ta.state === "done" && tb.state === "done", 60000);
    const got = await hex(
      await (await dir.getFileHandle("secret.bin")).getFile(),
    );

    // Unsaved caller: transfers end locally on the next call, nothing sent.
    const u = makeWorld();
    picker("unsaved.bin");
    u.a.start(randomFile(70, "Unsaved.mov"));
    await until(() => u.b.transfers.length);
    const ub = u.b.transfers[0];
    u.b._act.accept(ub);
    await until(() => ub.offset > 4 * 262144);
    u.up = false;
    u.a.interrupt();
    u.b.interrupt();
    await Promise.all(Object.values(u.lanes));
    u.up = true;
    const m0 = u.log.length;
    u.a.restore();
    u.b.restore();
    await quiet(400);
    const disk = (await (await dir.getFileHandle("unsaved.bin")).getFile())
      .size;
    return {
      hidden,
      leaked,
      heldA,
      heldB,
      back,
      auto,
      got,
      want,
      unsaved: [
        u.a.transfers.length,
        u.b.transfers.length,
        visible("A", "Unsaved.mov") || visible("B", "Unsaved.mov"),
        u.log.slice(m0).length,
        disk,
      ],
    };
  });
  assert.ok(r.hidden, "cards hidden while another friend is on the call");
  assert.equal(
    r.leaked,
    0,
    "nothing sent to the other friend, even for a forged want/resume",
  );
  assert.deepEqual([r.heldA, r.heldB], ["interrupted", "interrupted"]);
  step(
    "New call with a different saved friend: earlier cards hidden on both sides, transfers parked; forged want/resume with the real id -> 0 frames sent",
  );
  assert.ok(r.back);
  assert.equal(r.auto, 0);
  assert.equal(r.got, r.want);
  step(
    "Original friend calls again: cards return on hold, 0 frames until the sender pressed Resume, then finished and verified",
  );
  assert.deepEqual(r.unsaved, [0, 0, false, 0, 0]);
  step(
    "Unsaved caller: on the next call both sides drop the transfer, cards removed, partial file discarded (0 bytes), 0 frames sent",
  );
}

async function chatChecks(page) {
  await page.goto(base + "/");
  await page.waitForFunction(() => window.ready);
  const r = await page.evaluate(async () => {
    // legacy small file from the Rust side: u16 len + JSON header + bytes
    const meta = {
      id: "ab".repeat(16),
      name: "photo.png",
      size: 3,
      digest:
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };
    const head = new TextEncoder().encode(JSON.stringify(meta));
    const buf = new Uint8Array(2 + head.length + 3);
    new DataView(buf.buffer).setUint16(0, head.length);
    buf.set(head, 2);
    buf.set([97, 98, 99], 2 + head.length);
    chat.receive(buf.buffer);
    const seenSent = sent.find((s) => s.type === "seen");
    const link = document.querySelector("#messages .attachment");
    const linkText = await (await fetch(link.href)).text();
    chat.receive(buf.buffer); // duplicate id -> onFile still once
    const node = chat.message("hello", false);
    const isEntry =
      node.classList.contains("entry") && node.textContent.includes("hello");
    const draft = document.getElementById("draft");
    draft.value = "typed";
    document.getElementById("composer").requestSubmit();
    await new Promise((r) => setTimeout(r, 50));
    const cleared = draft.value === "";
    window.keep = true;
    draft.value = "keep me";
    document.getElementById("composer").requestSubmit();
    await new Promise((r) => setTimeout(r, 50));
    const kept = draft.value === "keep me";
    const chatSends = sent.filter((s) => s.type === "chat").length;
    // a streaming offer arrives through the same chat.receive
    const T = await import("/transfer.js");
    const offer = T.controlFrame({
      t: "offer",
      v: 1,
      id: "cd".repeat(16),
      key: "ef".repeat(16),
      name: "big.mkv",
      size: 5e9,
      mime: "",
    });
    chat.receive(offer.buffer);
    const cards = document.querySelectorAll(".xfer").length;
    chat.clear(); // new call, unsaved caller: the offer must not carry over
    const afterClear = document.querySelectorAll(".xfer").length;
    window.contactId = "friend-1";
    chat.receive(
      T.controlFrame({
        t: "offer",
        v: 1,
        id: "ce".repeat(16),
        key: "ef".repeat(16),
        name: "for-friend-1.mkv",
        size: 5e9,
        mime: "",
      }).buffer,
    );
    const shown = () => document.body.textContent.includes("for-friend-1.mkv");
    const saved = [shown()];
    chat.clear(); // same saved friend calls again
    saved.push(shown());
    window.contactId = "friend-2";
    chat.clear(); // a different saved friend
    saved.push(shown());
    window.contactId = null;
    chat.clear(); // an unsaved caller
    saved.push(shown());
    window.contactId = "friend-1";
    chat.clear(); // friend 1 again
    saved.push(shown());
    window.contactId = null;
    // big upload goes to the stream path, small to the legacy blob
    sent.length = 0;
    chat.upload(new File([new Uint8Array(10)], "small.txt"));
    const legacy =
      sent[0] instanceof Blob &&
      new Uint8Array(await sent[0].slice(0, 2).arrayBuffer())[1] === 9;
    chat.finish({ ...meta, id: "12".repeat(16), name: "small.txt", size: 10 });
    const big = new File([new Uint8Array(64 * 1048576 + 1)], "big.bin");
    chat.upload(big);
    await new Promise((r) => setTimeout(r, 30));
    const head2 = new Uint8Array(await sent[sent.length - 1].arrayBuffer());
    const offerSent =
      head2[0] === 255 &&
      head2[1] === 253 &&
      head2[2] === 1 &&
      JSON.parse(new TextDecoder().decode(head2.slice(3))).t === "offer";
    isPaired = false;
    chat.finish();
    const interrupted = chat.transfers.filter(
      (t) => t.state === "interrupted",
    ).length;
    return {
      seenSent: !!seenSent,
      linkText,
      filesSeen: filesSeen.map((f) => [f.meta.name, f.mine]),
      isEntry,
      cleared,
      kept,
      texts,
      chatSends,
      cards,
      afterClear,
      saved,
      legacy,
      offerSent,
      interrupted,
    };
  });
  assert.ok(r.seenSent && r.linkText === "abc");
  assert.deepEqual(r.filesSeen, [
    ["photo.png", false],
    ["small.txt", true],
  ]);
  step(
    "Legacy small-file receive still works (seen sent, blob intact); onFile once per attachment id, for received and sent",
  );
  assert.ok(r.isEntry);
  assert.ok(r.cleared && r.kept && r.chatSends === 0);
  assert.deepEqual(r.texts, ["typed", "keep me"]);
  step(
    "onMessage replaces send+display; returning false keeps the draft; message() returns its .entry node",
  );
  assert.equal(r.cards, 2);
  assert.equal(r.afterClear, 0, "unsaved caller's offer dropped on a new call");
  assert.deepEqual(r.saved, [true, true, false, false, true]);
  assert.ok(r.legacy && r.offerSent);
  assert.ok(r.interrupted >= 1);
  step(
    "[255,253] via chat.receive shows an offer card (chat + files); clear() on a new call: unsaved caller's offer dropped, a saved friend's shows only while that friend is on the call; ≤64 MiB uses the legacy blob, >64 MiB sends a stream offer; finish() while unpaired interrupts",
  );
  await page.screenshot({ path: path.join(OUT, "transfer-chat-panel.png") });
}

let base;
(async () => {
  await nodeChecks();
  const server = await serve();
  base = "http://127.0.0.1:" + server.address().port;
  const browser = await chromium.launch({
    executablePath: EDGE,
    headless: true,
  });
  try {
    const ctx = await browser.newContext({
      viewport: { width: 1280, height: 900 },
    });
    await harness(await ctx.newPage());
    await newCall(await ctx.newPage());
    await chatChecks(await ctx.newPage());
    console.log("PASS transfer checks");
  } finally {
    await browser.close();
    server.close();
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
