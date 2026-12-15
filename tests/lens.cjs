/** Sharp detail ("lens") checks. Runs with node and a local Edge, no network,
 * no camera or mic, nothing spent.
 *
 * Two real pages play the two friends. They load the real index.html, app.css,
 * lens.css, icons.js and lens.js; only app.js is replaced by a thin stand-in
 * (so no Rust process is needed). The wire between them is relayed here, and
 * every message is logged, so the exact bytes can be asserted.
 *
 *   node tests/lens.cjs            (BROWSER_EXE can point at another Chromium)
 */
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");

const WEB = path.join(__dirname, "..", "web");
const OUT = path.join(__dirname, "..", "checks");
const EDGE =
  process.env.BROWSER_EXE ||
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const TAB = "Vesper lens pattern " + Date.now();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const circ = (a, b) => {
  const d = Math.abs(a - b) % 256;
  return Math.min(d, 256 - d);
};
const summary = { steps: [], screenshots: [] };
const step = (name) => {
  summary.steps.push(name);
  console.log("•", name);
};

// A test picture whose pixel (x, y) is (x & 255, y & 255, 64), with a 1 px
// checkerboard patch at x 1000..1199, y 600..799 to prove single pixels survive.
const PATTERN = `
function pattern(W, H) {
  const c = document.createElement("canvas");
  c.width = W; c.height = H;
  const g = c.getContext("2d");
  const img = g.createImageData(W, H), u = new Uint32Array(img.data.buffer);
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    let r = x & 255, gg = y & 255, b = 64;
    if (x >= 1000 && x < 1200 && y >= 600 && y < 800) r = gg = b = (x + y) & 1 ? 255 : 0;
    u[y * W + x] = 0xff000000 | (b << 16) | (gg << 8) | r;
  }
  g.putImageData(img, 0, 0);
  return c;
}`;

// Stand-in for app.js: the same viewer behaviours the real app.js gives #viewer
// (1:1 toggle, drag pan, fullscreen, double click, quiet tools), and the same
// calls into lens (render / event / receive / reset).
const STUB = `
import { createLens } from "/lens.js";
import "/icons.js";
${PATTERN}
const $ = (id) => document.getElementById(id);
document.documentElement.dataset.theme = matchMedia("(prefers-color-scheme:light)").matches ? "light" : "dark";
// app.js starts with the conversation panel hidden on narrow windows.
document.body.classList.toggle("no-panel", matchMedia("(max-width:900px)").matches);
const state = { paired: true, remote: false, local: true, connected: true, sent: [], notes: [] };
const media = { tracks: [null, null, null, null] };
const encode = (blob) => new Promise((done) => {
  const r = new FileReader();
  r.onload = () => done(String(r.result).split(",")[1]);
  r.readAsDataURL(blob);
});
function send(data) {
  if (!state.connected) return false;
  if (data instanceof Blob) { encode(data).then((b) => window.__out("bin", b)); return true; }
  state.sent.push(data);
  window.__out("json", data);
  return true;
}
const lens = createLens({ send, notify: (t) => state.notes.push(t), media, timing: window.__timing });
function render() {
  const mine = media.tracks[2]?.readyState === "live";
  const sharing = mine || state.remote;
  $("media").hidden = !sharing;
  $("media").classList.toggle("sharing", sharing);
  $("lobby").hidden = true;
  $("viewer").hidden = !sharing;
  if (!sharing && document.fullscreenElement === $("viewer")) document.exitFullscreen().catch(() => {});
  $("friend-label").textContent = "Mira";
  if (!mine) state.local = false;
  if (!state.remote) state.local = true;
  $("screen-label").textContent = state.local ? "Your screen" : "Mira’s screen";
  $("frame-stats").textContent = state.local ? "Received · 3840 × 2160 · 30 fps" : "1280 × 720 · 30 fps · 9.1 Mbps";
  lens.render({ paired: state.paired, remoteScreen: state.remote, localScreen: state.local });
}
function viewerCanvas(W, H, dx, dy) {
  const c = document.createElement("canvas");
  c.width = W; c.height = H;
  const g = c.getContext("2d");
  const grad = g.createLinearGradient(0, 0, W, H);
  grad.addColorStop(0, "#26283a"); grad.addColorStop(1, "#171826");
  g.fillStyle = grad; g.fillRect(0, 0, W, H);
  g.fillStyle = "#3a3d57";
  for (let i = 0; i < 9; i++) g.fillRect(W * 0.08, H * (0.1 + i * 0.09), W * (0.3 + ((i * 37) % 40) / 100), H * 0.035);
  g.fillStyle = "#c8c6e8"; g.font = Math.round(H / 18) + "px system-ui";
  g.fillText("Stream preview " + W + " × " + H, W * 0.08, H * 0.07);
  g.fillStyle = "#ff0000"; g.beginPath(); g.arc(dx, dy, Math.round(H / 45), 0, 7); g.fill();
  setInterval(() => { g.fillStyle = (Date.now() >> 8) & 1 ? "#ffffff" : "#000000"; g.fillRect(W - 6, H - 6, 6, 6); }, 90);
  return c;
}
function live(c) {
  const track = c.captureStream(15).getVideoTracks()[0];
  const tick = setInterval(() => {
    if (track.readyState !== "live") return clearInterval(tick);
    const g = c.getContext("2d");
    g.fillStyle = (Date.now() >> 8) & 1 ? "#ffffff" : "#000000";
    g.fillRect(0, 0, 4, 4);
  }, 90);
  return track;
}
function attach(track) { $("screen-video").srcObject = track ? new MediaStream([track]) : null; }
window.H = {
  lens, state, media, render,
  share(W, Hh) {
    media.tracks[2]?.stop();
    const track = live(pattern(W, Hh));
    media.tracks[2] = track;
    attach(track);
    render();
  },
  async shareNative() {
    const stream = await navigator.mediaDevices.getDisplayMedia({ video: { frameRate: { ideal: 15 } }, audio: false, selfBrowserSurface: "exclude" });
    media.tracks[2]?.stop();
    const track = stream.getVideoTracks()[0];
    media.tracks[2] = track;
    attach(track);
    render();
    // like rtc.js: let the capturer produce a frame, then ask for the native size
    await new Promise((r) => setTimeout(r, 1500));
    const caps = track.getCapabilities?.() || {};
    if (caps.width?.max)
      await track.applyConstraints({
        width: { ideal: caps.width.max, max: caps.width.max },
        height: { ideal: caps.height.max, max: caps.height.max },
        frameRate: { ideal: 15, max: 15 },
        resizeMode: "none",
      });
    await new Promise((r) => setTimeout(r, 1200));
    return track.getSettings();
  },
  stopShare() { media.tracks[2]?.stop(); media.tracks[2] = null; attach(null); render(); },
  view(W, Hh, dx, dy) {
    state.remote = true; state.local = false;
    attach(viewerCanvas(W, Hh, dx, dy).captureStream(15).getVideoTracks()[0]);
    render();
  },
  endView() { state.remote = false; attach(null); render(); },
  center() {
    const img = document.querySelector(".lens-card img");
    const c = document.createElement("canvas");
    c.width = img.naturalWidth; c.height = img.naturalHeight;
    const g = c.getContext("2d", { willReadFrequently: true });
    g.drawImage(img, 0, 0);
    const px = (x, y) => Array.from(g.getImageData(x, y, 1, 1).data.slice(0, 3));
    return { w: c.width, h: c.height, mid: px(c.width >> 1, c.height >> 1) };
  },
};
window.__in = (type, payload) => {
  if (type === "json") return void lens.event(payload);
  return lens.receive(Uint8Array.from(atob(payload), (ch) => ch.charCodeAt(0)).buffer);
};
let drag;
$("viewport").onpointerdown = (e) => {
  if (!$("viewport").classList.contains("pixels")) return;
  drag = [e.clientX, e.clientY];
  $("viewport").setPointerCapture(e.pointerId);
};
$("viewport").onpointermove = (e) => {
  if (!drag) return;
  $("viewport").scrollBy(drag[0] - e.clientX, drag[1] - e.clientY);
  drag = [e.clientX, e.clientY];
};
$("viewport").onlostpointercapture = () => { drag = null; };
let quietTimer;
$("viewer").onpointermove = () => {
  $("viewer").classList.remove("quiet");
  clearTimeout(quietTimer);
  quietTimer = setTimeout(() => $("viewer").classList.add("quiet"), 2800);
};
$("zoom").onclick = () => {
  const on = $("viewport").classList.toggle("pixels");
  $("zoom").textContent = on ? "Fit" : "1:1";
};
$("fullscreen").onclick = async () => {
  if (document.fullscreenElement) await document.exitFullscreen();
  else await $("viewer").requestFullscreen();
};
$("screen-video").ondblclick = () => $("fullscreen").click();
const native = document.createElement("button");
native.id = "native";
native.style.cssText = "position:fixed;left:0;bottom:0;opacity:0;width:2px;height:2px;min-height:0;padding:0";
native.onclick = () => H.shareNative().then((s) => (window.nativeSettings = s), (e) => (window.nativeError = String(e)));
document.body.append(native);
render();
`;

function serve() {
  const types = {
    ".js": "text/javascript",
    ".css": "text/css",
    ".html": "text/html",
    ".png": "image/png",
    ".svg": "image/svg+xml",
  };
  return new Promise((done) => {
    const server = http.createServer((req, res) => {
      const rel =
        new URL(req.url, "http://x").pathname.slice(1) || "index.html";
      const file = path.join(WEB, path.normalize(rel));
      if (
        !file.startsWith(WEB) ||
        !fs.existsSync(file) ||
        !fs.statSync(file).isFile()
      ) {
        res.writeHead(404);
        return res.end();
      }
      res.writeHead(200, {
        "content-type": types[path.extname(file)] || "application/octet-stream",
        "cache-control": "no-store",
      });
      fs.createReadStream(file).pipe(res);
    });
    server.listen(0, "127.0.0.1", () => done(server));
  });
}

/** Two friends and the wire between them. gate.AB.bin = false holds replies. */
async function makePair(browser, base, opts = {}) {
  const { width = 1440, height = 900, theme = "dark", timing } = opts;
  const log = [],
    held = [],
    gate = { AB: { json: true, bin: true }, BA: { json: true, bin: true } },
    queue = { A: Promise.resolve(), B: Promise.resolve() };
  const pages = {};
  for (const name of ["A", "B"]) {
    const context = await browser.newContext({
      viewport: { width, height },
      colorScheme: theme,
    });
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    page.errors = [];
    page.on("pageerror", (e) => page.errors.push(e.message));
    if (timing) await page.addInitScript((t) => (window.__timing = t), timing);
    await page.route("**/app.js", (r) =>
      r.fulfill({ contentType: "text/javascript", body: STUB }),
    );
    pages[name] = page;
  }
  for (const [from, to, dir] of [
    ["A", "B", "AB"],
    ["B", "A", "BA"],
  ]) {
    await pages[from].exposeFunction("__out", (type, payload) => {
      log.push({ from, type, payload });
      if (!gate[dir][type]) {
        if (type === "bin") held.push({ from, payload });
        return;
      }
      queue[to] = queue[to].then(() =>
        pages[to]
          .evaluate(([t, p]) => window.__in(t, p), [type, payload])
          .catch(() => {}),
      );
    });
  }
  for (const name of ["A", "B"]) {
    await pages[name].goto(base);
    await pages[name].waitForFunction(() => window.H);
  }
  return (lastPair = {
    A: pages.A,
    B: pages.B,
    log,
    held,
    gate,
    opts,
    kinds: (from) =>
      log
        .filter((m) => m.from === from && m.type === "json")
        .map((m) => m.payload.kind),
    async settle() {
      await Promise.all([queue.A, queue.B]);
      await sleep(120);
      await Promise.all([queue.A, queue.B]);
    },
    async close() {
      await pages.A.context().close();
      await pages.B.context().close();
    },
  });
}
let lastPair;

async function shot(page, name) {
  const file = path.join(OUT, "lens-" + name + ".png");
  await page.screenshot({ path: file });
  summary.screenshots.push(file);
  return file;
}

/** Centre of the red marker inside the shared picture, in page pixels. */
let tool;
async function findDot(page) {
  const box = await page.evaluate(() => {
    const r = document.getElementById("viewport").getBoundingClientRect();
    return { x: r.left, y: r.top, w: r.width, h: r.height };
  });
  const b64 = (await page.screenshot()).toString("base64");
  const hit = await tool.evaluate(
    async ([data, area]) => {
      const img = new Image();
      img.src = "data:image/png;base64," + data;
      await img.decode();
      const c = document.createElement("canvas");
      c.width = img.width;
      c.height = img.height;
      const g = c.getContext("2d", { willReadFrequently: true });
      g.drawImage(img, 0, 0);
      const w = Math.ceil(area.w);
      const { data: d } = g.getImageData(
        Math.floor(area.x),
        Math.floor(area.y),
        w,
        Math.ceil(area.h),
      );
      let n = 0,
        sx = 0,
        sy = 0;
      for (let i = 0; i < d.length; i += 4)
        if (d[i] > 180 && d[i + 1] < 90 && d[i + 2] < 90) {
          const p = i / 4;
          sx += p % w;
          sy += Math.floor(p / w);
          n++;
        }
      return n ? { x: area.x + sx / n, y: area.y + sy / n, n } : null;
    },
    [b64, box],
  );
  assert.ok(hit && hit.n >= 6, "the marker is visible in the shared picture");
  return hit;
}

const asks = (P) =>
  P.log.filter(
    (m) => m.from === "B" && m.type === "json" && m.payload.kind === "ask",
  );
const lastAsk = (P) => asks(P).at(-1)?.payload;
const count = (P, from, kind) =>
  P.log.filter(
    (m) => m.from === from && m.type === "json" && m.payload.kind === kind,
  ).length;
const bins = (P) => P.log.filter((m) => m.type === "bin");
const cardOpen = (P) =>
  P.B.evaluate(() => !document.querySelector(".lens-card").hidden);
const armed = (P) =>
  P.B.evaluate(() =>
    document.getElementById("viewer").classList.contains("lens-armed"),
  );
const note = (page) =>
  page.evaluate(() => {
    const n = document.querySelector(".lens-note");
    return n.hidden ? "" : n.textContent;
  });
const chip = async (page) => (await page.textContent(".lens-chip")).trim();
const b64bytes = (b64) => Buffer.from(b64, "base64");
async function until(fn, what, ms = 6000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const v = await fn();
    if (v) return v;
    await sleep(40);
  }
  assert.fail("timed out waiting for " + what);
}
const heldReply = (P) =>
  until(() => P.held.pop(), "a held reply").then((h) => h.payload);

/** Share, view, ask for permission, allow: leaves the viewer in pick mode. */
async function grant(P, share = [3840, 2160], view = [1280, 720, 900, 433]) {
  await P.A.evaluate(([w, h]) => H.share(w, h), share);
  await P.B.evaluate(([w, h, x, y]) => H.view(w, h, x, y), view);
  await P.settle();
  await P.B.click(".lens-btn");
  await P.settle();
  await P.A.click(".lens-chip");
  await P.settle();
  assert.equal(await armed(P), true, "allowing arms a viewer who asked");
}

/** Click the marker. Checks where the ask points and what the crop shows. */
async function pickDot(P, W, H, tx, ty, tol) {
  const dot = await findDot(P.B);
  const before = asks(P).length;
  await P.B.mouse.click(dot.x, dot.y);
  await P.B.waitForSelector(".lens-card:not([hidden])");
  await P.settle();
  assert.equal(asks(P).length, before + 1, "one click, one ask");
  const ask = lastAsk(P);
  assert.ok(
    Math.abs(ask.x * W - tx) <= tol,
    "ask.x*W " +
      (ask.x * W).toFixed(1) +
      " vs marker " +
      tx +
      " (±" +
      tol +
      ")",
  );
  assert.ok(
    Math.abs(ask.y * H - ty) <= tol,
    "ask.y*H " +
      (ask.y * H).toFixed(1) +
      " vs marker " +
      ty +
      " (±" +
      tol +
      ")",
  );
  const crop = await P.B.evaluate(() => H.center());
  assert.ok(
    circ(crop.mid[0], Math.round(ask.x * W)) <= 6,
    "crop centre x " + crop.mid[0] + " vs " + Math.round(ask.x * W),
  );
  assert.ok(
    circ(crop.mid[1], Math.round(ask.y * H)) <= 6,
    "crop centre y " + crop.mid[1] + " vs " + Math.round(ask.y * H),
  );
  return { dot, ask, crop };
}
const closeCard = async (P) => {
  if (await cardOpen(P)) await P.B.click(".lens-close");
};
const receive = (P, payload) =>
  P.B.evaluate(
    (b64) =>
      H.lens.receive(Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)).buffer),
    payload,
  );
const noErrors = (P) => {
  assert.deepEqual(P.A.errors, [], "presenter page errors");
  assert.deepEqual(P.B.errors, [], "viewer page errors");
};

(async () => {
  fs.mkdirSync(OUT, { recursive: true });
  const server = await serve();
  const base = "http://127.0.0.1:" + server.address().port + "/";
  const browser = await chromium.launch({
    headless: true,
    executablePath: EDGE,
    args: [
      "--auto-select-tab-capture-source-by-title=" + TAB,
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
      "--disable-backgrounding-occluded-windows",
    ],
  });
  tool = await browser.newPage();
  try {
    // ================================================================ main
    const P = await makePair(browser, base);
    step("consent: nothing is allowed until the presenter opts in");
    await P.A.evaluate(() => H.share(3840, 2160));
    await P.B.evaluate(() => H.view(1280, 720, 900, 433));
    await P.settle();
    assert.deepEqual(
      P.log.map((m) => m.from + ":" + m.payload.kind),
      ["B:sync", "A:deny"],
    );
    const shareId = P.log[1].payload.id;
    assert.match(shareId, /^[0-9a-f]{16}$/);
    assert.ok(
      await P.B.isVisible(".lens-btn"),
      "Detail button shows while viewing a remote screen",
    );
    assert.ok(
      await P.A.isVisible(".lens-chip"),
      "opt-in chip shows for the presenter",
    );
    assert.equal(await chip(P.A), "Allow detail");
    await P.B.click(".lens-btn");
    await P.settle();
    assert.equal(count(P, "B", "request"), 1);
    assert.equal(asks(P).length, 0, "no ask before consent");
    assert.match(await note(P.B), /Asked Mira/);
    assert.ok(
      await P.A.evaluate(() =>
        document.querySelector(".lens-chip").classList.contains("want"),
      ),
    );
    assert.ok(
      (await P.A.evaluate(() => H.state.notes)).some((t) =>
        /would like sharp detail/.test(t),
      ),
    );
    await shot(P.A, "presenter-asked-1440-dark");
    await P.B.click(".lens-btn");
    await P.settle();
    assert.equal(
      count(P, "B", "request"),
      1,
      "repeat clicks do not spam the presenter",
    );
    await P.A.evaluate(
      (id) =>
        H.lens.event({
          type: "lens",
          kind: "ask",
          id: id + "0123456789abcdef",
          x: 0.5,
          y: 0.5,
        }),
      shareId,
    );
    await P.settle();
    assert.equal(
      bins(P).length,
      0,
      "a forged ask gets no picture without consent",
    );

    step("consent: allowing arms the viewer who asked");
    await P.A.click(".lens-chip");
    await P.settle();
    assert.ok((await chip(P.A)).startsWith("Detail on · "));
    assert.equal(await armed(P), true);
    assert.match(await note(P.B), /Click the spot/);
    await shot(P.B, "armed-1440-dark");

    step("letterbox: a click on the empty bar sends nothing");
    const bar = await P.B.evaluate(() => {
      const v = document.getElementById("viewport").getBoundingClientRect();
      const t = document.getElementById("screen-video");
      return v.width / v.height > t.videoWidth / t.videoHeight
        ? { x: v.left + 4, y: v.top + v.height / 2 }
        : { x: v.left + v.width / 2, y: v.top + 4 };
    });
    await P.B.mouse.click(bar.x, bar.y);
    await P.settle();
    assert.equal(asks(P).length, 0);
    assert.match(await note(P.B), /inside the screen/);
    assert.equal(await armed(P), true, "still picking");

    step("letterbox: clicking the marker crops exactly there (fit mode)");
    const fit = await pickDot(P, 3840, 2160, 2700, 1299, 14);
    assert.deepEqual(
      [fit.crop.w, fit.crop.h],
      [960, 600],
      "960 x 600 crop of a 3840 wide frame",
    );
    assert.match(
      await P.B.textContent(".lens-meta"),
      /Snapshot · 960 × 600 px · lossless/,
    );
    assert.equal(await armed(P), false);
    const wire = b64bytes(bins(P)[0].payload);
    assert.deepEqual([wire[0], wire[1]], [255, 255]);
    assert.equal(
      wire.subarray(2, 34).toString("ascii"),
      lastAsk(P).id,
      "reply echoes the ask id",
    );
    assert.deepEqual(
      [...wire.subarray(34, 42)],
      [137, 80, 78, 71, 13, 10, 26, 10],
      "PNG follows the id",
    );
    assert.ok(wire.length <= 2 * 1024 * 1024, "whole reply within 2 MiB");
    summary.cropBytes = wire.length - 34;
    await shot(P.B, "crop-1440-dark");
    await shot(P.A, "presenter-on-1440-dark");

    step("sharpness: a 1 px checkerboard arrives pixel for pixel");
    await sleep(700);
    P.gate.AB.bin = false;
    await P.A.evaluate(
      (i) =>
        H.lens.event({
          type: "lens",
          kind: "ask",
          id: i,
          x: 1100 / 3840,
          y: 700 / 2160,
        }),
      shareId + "feedfacefeedface",
    );
    const raw = await heldReply(P);
    P.gate.AB.bin = true;
    const edges = await P.B.evaluate(async (b64) => {
      const png = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)).slice(34);
      const bmp = await createImageBitmap(
        new Blob([png], { type: "image/png" }),
      );
      const c = document.createElement("canvas");
      c.width = bmp.width;
      c.height = bmp.height;
      const g = c.getContext("2d", { willReadFrequently: true });
      g.drawImage(bmp, 0, 0);
      const d = g.getImageData(0, 0, c.width, c.height).data;
      // window origin is (620, 400): the patch starts at (380, 200) in the crop
      let good = 0,
        total = 0;
      for (let y = 220; y < 380; y += 3)
        for (let x = 400; x < 560; x += 3) {
          total++;
          if (
            Math.abs(d[(y * c.width + x) * 4] - d[(y * c.width + x + 1) * 4]) >
            180
          )
            good++;
        }
      return { w: c.width, h: c.height, good, total };
    }, raw);
    assert.deepEqual([edges.w, edges.h], [960, 600]);
    assert.ok(
      edges.good / edges.total > 0.97,
      "single pixel detail kept " + edges.good + "/" + edges.total,
    );
    await sleep(600); // the presenter spaces crops 450 ms apart

    step("close: Escape ends picking");
    await closeCard(P);
    await P.B.click(".lens-btn");
    assert.match(await note(P.B), /Esc cancels/);
    await P.B.keyboard.press("Escape");
    assert.equal(await armed(P), false);

    step("1:1 mode: a pan drag never picks, a tap does");
    await P.B.click("#zoom");
    await P.B.evaluate(() =>
      document.getElementById("viewport").scrollTo(9999, 0),
    );
    await P.B.click(".lens-btn");
    const before1 = asks(P).length;
    const mid = await P.B.evaluate(() => {
      const r = document.getElementById("viewport").getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    });
    await P.B.mouse.move(mid.x, mid.y);
    await P.B.mouse.down();
    await P.B.mouse.move(mid.x - 60, mid.y, { steps: 6 });
    await P.B.mouse.up();
    await P.settle();
    assert.equal(asks(P).length, before1, "dragging to pan is not a pick");
    assert.equal(await armed(P), true, "still picking after a pan");
    await P.B.evaluate(() =>
      document.getElementById("viewport").scrollTo(9999, 0),
    );
    await pickDot(P, 3840, 2160, 2700, 1299, 12);
    await shot(P.B, "crop-1to1-1440-dark");
    await P.B.click(".lens-close");
    await P.B.click("#zoom");

    step("fullscreen: the crop and its close button stay usable");
    await sleep(700);
    await P.B.click("#fullscreen");
    await P.B.waitForFunction(
      () => document.fullscreenElement?.id === "viewer",
    );
    await P.B.click(".lens-btn");
    await pickDot(P, 3840, 2160, 2700, 1299, 14);
    const full = await P.B.evaluate(() => {
      const c = document.querySelector(".lens-card").getBoundingClientRect();
      const x = document.querySelector(".lens-close").getBoundingClientRect();
      const hit = document.elementFromPoint(
        x.left + x.width / 2,
        x.top + x.height / 2,
      );
      return {
        inside:
          c.left >= 0 &&
          c.top >= 0 &&
          c.right <= innerWidth &&
          c.bottom <= innerHeight,
        closeHit: !!hit?.closest(".lens-close"),
        fs: document.fullscreenElement?.id,
      };
    });
    assert.deepEqual(full, { inside: true, closeHit: true, fs: "viewer" });
    await shot(P.B, "crop-fullscreen-1440-dark");
    await P.B.mouse.move(5, 5);
    await sleep(3200);
    assert.equal(
      await cardOpen(P),
      true,
      "the crop stays while the tools go quiet",
    );
    await P.B.click(".lens-close");
    assert.equal(await cardOpen(P), false);
    step("fullscreen: the picking double click does not toggle fullscreen");
    await sleep(700);
    await P.B.click(".lens-btn");
    const dd = await findDot(P.B);
    await P.B.mouse.dblclick(dd.x, dd.y);
    await P.settle();
    assert.equal(
      await P.B.evaluate(() => document.fullscreenElement?.id),
      "viewer",
    );
    await until(() => cardOpen(P), "the crop");
    await P.B.click(".lens-close");
    await P.B.evaluate(() => document.exitFullscreen());
    await P.B.waitForFunction(() => !document.fullscreenElement);

    step("pillarbox: a portrait share maps through the side bars");
    await P.B.evaluate(() => H.endView());
    await P.A.evaluate(() => H.stopShare());
    await P.settle();
    P.log.length = 0;
    await grant(P, [2160, 3840], [720, 1280, 500, 900]);
    await sleep(700);
    await pickDot(P, 2160, 3840, 1500, 2700, 16);
    await shot(P.B, "crop-portrait-1440-dark");

    step("share change: a new share closes the crop and revokes the grant");
    const denies = count(P, "A", "deny");
    const oldGrant = lastAsk(P).id.slice(0, 16);
    await P.A.evaluate(() => H.share(1920, 1080));
    await P.settle();
    assert.equal(
      count(P, "A", "deny"),
      denies + 1,
      "the new track announces a new, closed share",
    );
    assert.equal(await cardOpen(P), false, "crop closed");
    assert.equal(
      await P.B.evaluate(() =>
        document.querySelector(".lens-btn").classList.contains("lens-wait"),
      ),
      true,
    );
    assert.equal(await chip(P.A), "Allow detail");
    const sent = bins(P).length;
    await P.A.evaluate(
      (i) =>
        H.lens.event({
          type: "lens",
          kind: "ask",
          id: i + "aaaaaaaaaaaaaaaa",
          x: 0.4,
          y: 0.4,
        }),
      oldGrant,
    );
    await P.settle();
    assert.equal(bins(P).length, sent, "the old grant gets no picture");

    step("share stop: chip and button go, viewer drops everything");
    await P.A.evaluate(() => H.stopShare());
    await P.B.evaluate(() => H.endView());
    await P.settle();
    assert.equal(await P.A.isVisible(".lens-chip"), false);
    assert.equal(await P.B.isVisible(".lens-btn"), false);
    assert.equal(await cardOpen(P), false);

    // ================================================================ stale
    step("stale replies: every malformed or unexpected reply is refused");
    P.log.length = 0;
    P.held.length = 0;
    await grant(P);
    await sleep(700);
    P.gate.AB.bin = false;
    const dotS = await findDot(P.B);
    await P.B.mouse.click(dotS.x, dotS.y);
    const held1 = await heldReply(P);
    await P.B.waitForFunction(() =>
      document.querySelector(".lens-note").textContent.includes("Getting"),
    );
    const mutate = (fn) => {
      const b = b64bytes(held1);
      fn(b);
      return b.toString("base64");
    };
    const refused = {
      "wrong prefix": mutate((b) => (b[0] = 254)),
      "wrong prefix 2": mutate((b) => (b[1] = 0)),
      "id not hex": mutate((b) => (b[5] = 0x47)),
      "another request": mutate((b) => (b[2] = b[2] === 0x30 ? 0x31 : 0x30)),
      "not a PNG": mutate((b) => b.fill(0, 34, 42)),
      "bad IHDR": mutate((b) => b.fill(0, 42, 46)),
      "absurd size": mutate((b) => b.writeUInt32BE(70000, 50)),
      truncated: b64bytes(held1).subarray(0, 50).toString("base64"),
      "over 2 MiB": Buffer.concat([
        b64bytes(held1),
        Buffer.alloc(2 * 1024 * 1024),
      ]).toString("base64"),
    };
    for (const [why, payload] of Object.entries(refused))
      assert.equal(await receive(P, payload), false, why);
    assert.equal(
      await P.B.evaluate(() => H.lens.receive("nope")),
      false,
      "not a buffer",
    );
    assert.equal(
      await P.B.evaluate(() => H.lens.receive(new ArrayBuffer(0))),
      false,
      "empty",
    );
    assert.equal(await cardOpen(P), false, "nothing shown for any bad reply");
    assert.match(
      await note(P.B),
      /Getting/,
      "the real request is still pending after all that",
    );
    assert.equal(
      await receive(P, held1),
      true,
      "the genuine reply is accepted",
    );
    await P.B.waitForSelector(".lens-card:not([hidden])");
    assert.equal(
      await receive(P, held1),
      false,
      "the same reply twice is stale",
    );
    await P.B.click(".lens-close");

    step("stale replies: a reply for a grant that moved on is dropped");
    await sleep(700);
    await P.B.click(".lens-btn");
    const dotT = await findDot(P.B);
    await P.B.mouse.click(dotT.x, dotT.y);
    const held2 = await heldReply(P);
    await P.A.evaluate(() => H.share(3840, 2160));
    await P.settle();
    assert.equal(await receive(P, held2), false, "reply for a revoked grant");
    assert.equal(await cardOpen(P), false);

    step("stale replies: nothing survives a reset");
    await P.B.click(".lens-btn");
    await P.settle();
    await P.A.click(".lens-chip");
    await P.settle();
    await sleep(700);
    const dotU = await findDot(P.B);
    await P.B.mouse.click(dotU.x, dotU.y);
    const held3 = await heldReply(P);
    await P.B.evaluate(() => H.lens.reset());
    assert.equal(await receive(P, held3), false, "reply after reset");
    assert.equal(await armed(P), false);
    assert.equal(await cardOpen(P), false);
    P.gate.AB.bin = true;

    // ============================================================ presenter
    step("presenter: malformed and hostile messages are ignored");
    await P.A.evaluate(() => H.lens.reset());
    await P.A.evaluate(() => H.share(3840, 2160));
    P.log.length = 0;
    await P.A.click(".lens-chip");
    await P.settle();
    const idNow = P.log.find(
      (m) => m.from === "A" && m.payload.kind === "allow",
    ).payload.id;
    P.log.length = 0;
    const ok = idNow + "0123456789abcdef";
    const bad = [
      { type: "lens", kind: "ask", id: ok, x: 1.5, y: 0.5 },
      { type: "lens", kind: "ask", id: ok, x: -0.1, y: 0.5 },
      { type: "lens", kind: "ask", id: ok, x: NaN, y: 0.5 },
      { type: "lens", kind: "ask", id: ok, x: Infinity, y: 0.5 },
      { type: "lens", kind: "ask", id: ok, x: "0.5", y: 0.5 },
      { type: "lens", kind: "ask", id: ok, x: 0.5 },
      { type: "lens", kind: "ask", id: ok + "ff", x: 0.5, y: 0.5 },
      { type: "lens", kind: "ask", id: "g".repeat(32), x: 0.5, y: 0.5 },
      { type: "lens", kind: "ask", id: "x".repeat(65), x: 0.5, y: 0.5 },
      { type: "lens", kind: "ask", id: "é".repeat(32), x: 0.5, y: 0.5 },
      { type: "lens", kind: "ASK", id: ok, x: 0.5, y: 0.5 },
      { type: "lens", kind: "ask".repeat(8), id: ok, x: 0.5, y: 0.5 },
      { type: "chat", kind: "ask", id: ok, x: 0.5, y: 0.5 },
      { type: "lens", kind: "ask", id: 7, x: 0.5, y: 0.5 },
      { type: "lens", kind: "launch", id: ok, x: 0.5, y: 0.5 },
      { type: "lens", kind: "allow", id: ok, x: 0.5, y: 0.5 },
      { type: "lens", kind: "deny", id: "zz", x: 0.5, y: 0.5 },
      null,
      "ask",
      42,
    ];
    for (const m of bad) await P.A.evaluate((e) => H.lens.event(e), m);
    await P.settle();
    assert.equal(
      P.log.length,
      0,
      "no reply to any malformed message: " + JSON.stringify(P.log.slice(0, 2)),
    );
    await sleep(600);
    await P.A.evaluate((e) => H.lens.event(e), {
      type: "lens",
      kind: "ask",
      id: ok,
      x: 0,
      y: 1,
    });
    await until(() => bins(P).length === 1, "the corner crop");
    const corner = await P.B.evaluate(async (b64) => {
      const png = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0)).slice(34);
      const bmp = await createImageBitmap(
        new Blob([png], { type: "image/png" }),
      );
      const c = document.createElement("canvas");
      c.width = bmp.width;
      c.height = bmp.height;
      const g = c.getContext("2d", { willReadFrequently: true });
      g.drawImage(bmp, 0, 0);
      return {
        w: bmp.width,
        h: bmp.height,
        px: Array.from(g.getImageData(10, c.height - 11, 1, 1).data),
      };
    }, bins(P)[0].payload);
    assert.deepEqual([corner.w, corner.h], [960, 600]);
    assert.ok(
      circ(corner.px[0], 10) <= 6 && circ(corner.px[1], 2160 - 11) <= 6,
      "corner window pinned inside the frame",
    );

    step("presenter: rate limit and flood control");
    P.log.length = 0;
    const spaced = [];
    for (let i = 0; i < 13; i++) {
      await P.A.evaluate(
        ([id, i]) =>
          H.lens.event({
            type: "lens",
            kind: "ask",
            id: id + "0000000000" + String(i).padStart(6, "0"),
            x: 0.5,
            y: 0.5,
          }),
        [idNow, i],
      );
      await sleep(520);
    }
    await P.settle();
    const served = bins(P).length,
      busy = count(P, "A", "busy");
    assert.ok(
      served <= 12 && served + busy === 13 && busy >= 1,
      "12 crops per 10 s at most: served " + served + ", busy " + busy,
    );
    const mark = P.log.length;
    await P.A.evaluate((id) => {
      for (let i = 0; i < 60; i++)
        H.lens.event({
          type: "lens",
          kind: "ask",
          id: id + "ffff00000000" + String(i).padStart(4, "0"),
          x: 0.5,
          y: 0.5,
        });
    }, idNow);
    await P.settle();
    const replies = P.log.length - mark;
    assert.equal(bins(P).length, served, "a burst gets no extra pictures");
    assert.ok(
      replies <= 27,
      "a flood of 60 asks is answered at most " +
        replies +
        " times, then ignored",
    );
    const quietMark = P.log.length;
    await P.A.evaluate(() => {
      for (let i = 0; i < 30; i++) {
        H.lens.event({ type: "lens", kind: "sync", id: "-", x: 0, y: 0 });
        H.lens.event({ type: "lens", kind: "request", id: "-", x: 0, y: 0 });
      }
    });
    await P.settle();
    assert.equal(
      P.log.length,
      quietMark,
      "sync and request spam gets no replies once the budget is spent",
    );
    summary.flood = { served, busy, burstReplies: replies };
    noErrors(P);
    await P.close();

    // ===================================================== viewer rate limit
    step("viewer rate limit: a second pick right after the first is refused");
    const R = await makePair(browser, base, { timing: { gap: 3000 } });
    await grant(R);
    const first = await pickDot(R, 3840, 2160, 2700, 1299, 14);
    await R.B.click(".lens-close");
    await R.B.click(".lens-btn");
    await R.B.mouse.click(first.dot.x, first.dot.y);
    assert.match(await note(R.B), /One moment/);
    assert.equal(asks(R).length, 1, "the second ask was never sent");
    assert.equal(await armed(R), true, "still picking");
    await sleep(3000);
    await R.B.mouse.click(first.dot.x, first.dot.y);
    await R.B.waitForSelector(".lens-card:not([hidden])");
    assert.equal(asks(R).length, 2, "allowed again after the gap");
    noErrors(R);
    await R.close();

    // ========================================================= fallback
    step(
      "fallback: without ImageCapture the crop is read through a video element",
    );
    const F = await makePair(browser, base);
    await F.A.evaluate(() => {
      Object.defineProperty(window, "ImageCapture", {
        value: undefined,
        configurable: true,
      });
    });
    await grant(F);
    await pickDot(F, 3840, 2160, 2700, 1299, 14);
    assert.equal(await F.A.evaluate(() => typeof ImageCapture), "undefined");
    noErrors(F);
    await F.close();

    // ============================================================= timing
    step(
      "expiry: the grant ends on its own, on both sides, and the crop goes first",
    );
    const T = await makePair(browser, base, {
      timing: { grant: 6000, view: 2000, pending: 1500 },
    });
    await grant(T);
    const t0 = Date.now();
    await pickDot(T, 3840, 2160, 2700, 1299, 14);
    await T.B.waitForSelector(".lens-card", { state: "hidden", timeout: 5000 });
    assert.ok(Date.now() - t0 >= 1800, "a crop lives for its lifetime");
    assert.ok(
      await T.B.evaluate(
        () =>
          !document.querySelector(".lens-btn").classList.contains("lens-wait"),
      ),
      "still allowed",
    );
    await T.A.waitForFunction(
      () =>
        document.querySelector(".lens-chip").textContent.trim() ===
        "Allow detail",
      null,
      { timeout: 6000 },
    );
    await T.B.waitForFunction(
      () => document.querySelector(".lens-btn").classList.contains("lens-wait"),
      null,
      { timeout: 6000 },
    );
    await T.settle();
    assert.ok(Date.now() - t0 >= 5500, "not earlier than the grant lifetime");
    const afterExpiry = bins(T).length;
    await T.A.evaluate(() =>
      H.lens.event({
        type: "lens",
        kind: "ask",
        id: "0".repeat(32),
        x: 0.5,
        y: 0.5,
      }),
    );
    await T.settle();
    assert.equal(bins(T).length, afterExpiry, "no picture after expiry");
    noErrors(T);
    await T.close();

    step("pending: no reply times out, and a late reply is refused");
    const Q = await makePair(browser, base, {
      timing: { grant: 60000, view: 60000, pending: 1500 },
    });
    await grant(Q);
    await sleep(700);
    Q.gate.AB.bin = false;
    const dq = await findDot(Q.B);
    await Q.B.mouse.click(dq.x, dq.y);
    const late = await heldReply(Q);
    await Q.B.waitForFunction(
      () =>
        document.querySelector(".lens-note").textContent.startsWith("No reply"),
      null,
      { timeout: 5000 },
    );
    assert.equal(await receive(Q, late), false, "late reply after the timeout");
    assert.equal(await cardOpen(Q), false);
    await Q.B.click(".lens-btn");
    Q.gate.AB.bin = true;
    await pickDot(Q, 3840, 2160, 2700, 1299, 14);
    noErrors(Q);
    await Q.close();

    // ============================================================ layouts
    for (const cfg of [
      { width: 1280, height: 720, theme: "light" },
      { width: 390, height: 844, theme: "dark" },
      { width: 320, height: 580, theme: "light" },
      { width: 844, height: 390, theme: "dark" },
    ]) {
      const tag = cfg.width + "x" + cfg.height + "-" + cfg.theme;
      step("layout " + tag);
      const L = await makePair(browser, base, cfg);
      await grant(L);
      await shot(L.B, "armed-" + tag);
      const contentW = await L.B.evaluate(() => {
        const r = document
          .getElementById("screen-video")
          .getBoundingClientRect();
        return Math.min(r.width, (r.height * 16) / 9);
      });
      await pickDot(
        L,
        3840,
        2160,
        2700,
        1299,
        Math.ceil((3840 / contentW) * 3) + 8,
      );
      const geo = await L.B.evaluate(() => {
        const box = (s) => document.querySelector(s).getBoundingClientRect();
        const v = box("#viewer"),
          c = box(".lens-card"),
          x = box(".lens-close"),
          t = box("#view-tools"),
          i = box("#screen-info");
        const hit = document.elementFromPoint(
          x.left + x.width / 2,
          x.top + x.height / 2,
        );
        const cut = (a, b) =>
          a.left < b.right &&
          a.right > b.left &&
          a.top < b.bottom &&
          a.bottom > b.top;
        return {
          inside:
            c.left >= v.left &&
            c.right <= v.right &&
            c.top >= v.top &&
            c.bottom <= v.bottom,
          closeHit: !!hit?.closest(".lens-close"),
          closeSize: [x.width, x.height],
          overflowX: document.documentElement.scrollWidth > innerWidth,
          overTools: cut(c, t),
          coversTools:
            c.left <= t.left &&
            c.right >= t.right &&
            c.top <= t.top &&
            c.bottom >= t.bottom,
          overInfo: cut(c, i),
          card: [c.width, c.height],
          viewer: [v.width, v.height],
        };
      });
      console.log("   ", JSON.stringify(geo));
      assert.equal(geo.inside, true, "crop inside the viewer");
      assert.equal(geo.closeHit, true, "close button reachable");
      assert.ok(
        geo.closeSize[0] >= 36 && geo.closeSize[1] >= 36,
        "close target at least 36 px",
      );
      assert.equal(geo.overflowX, false, "no sideways scrolling");
      assert.ok(
        !geo.overTools || (cfg.height <= 520 && geo.coversTools),
        "crop is clear of the tool row, or (short windows) covers it completely",
      );
      await shot(L.B, "crop-" + tag);
      await shot(L.A, "presenter-" + tag);
      const chipBox = await L.A.evaluate(() => {
        const c = document.querySelector(".lens-chip").getBoundingClientRect();
        const v = document.getElementById("viewer").getBoundingClientRect();
        return (
          c.left >= v.left &&
          c.right <= v.right &&
          c.top >= v.top &&
          c.bottom <= v.bottom
        );
      });
      assert.equal(chipBox, true, "opt-in chip stays inside the viewer");
      noErrors(L);
      await L.close();
    }

    // ========================================================== real capture
    step("native capture: a real getDisplayMedia track gives a 1:1 crop");
    const N = await makePair(browser, base);
    const tab = await N.A.context().newPage();
    await tab.setViewportSize({ width: 3840, height: 2160 });
    await tab.setContent(
      "<title>" +
        TAB +
        "</title><style>body{margin:0;background:#000}canvas{display:block}</style><body><script>" +
        PATTERN +
        "document.body.append(pattern(3840,2160));</script></body>",
    );
    await tab.waitForSelector("canvas");
    await N.A.bringToFront();
    await N.A.click("#native");
    await N.A.waitForFunction(
      () => window.nativeSettings || window.nativeError,
      null,
      { timeout: 15000 },
    );
    const settings = await N.A.evaluate(
      () => window.nativeSettings || { error: window.nativeError },
    );
    console.log("    capture", JSON.stringify(settings));
    assert.ok(!settings.error, settings.error);
    assert.equal(settings.displaySurface, "browser");
    assert.deepEqual(
      [settings.width, settings.height],
      [3840, 2160],
      "captured at native size",
    );
    await N.B.evaluate(() => H.view(1280, 720, 900, 433));
    await N.settle();
    await N.B.click(".lens-btn");
    await N.settle();
    await N.A.click(".lens-chip");
    await N.settle();
    await pickDot(
      N,
      settings.width,
      settings.height,
      (900 / 1280) * settings.width,
      (433 / 720) * settings.height,
      16,
    );
    const nativeCrop = await N.B.evaluate(() => H.center());
    summary.native = { capture: settings, crop: [nativeCrop.w, nativeCrop.h] };
    assert.deepEqual([nativeCrop.w, nativeCrop.h], [960, 600]);
    await shot(N.B, "crop-native-1440-dark");
    noErrors(N);
    await N.close();

    fs.writeFileSync(
      path.join(OUT, "lens.json"),
      JSON.stringify(summary, null, 2),
    );
    console.log("PASS", summary.steps.length, "checks");
  } catch (e) {
    console.error(e);
    if (lastPair)
      console.error(
        "wire log of the last pair:",
        lastPair.log
          .map(
            (m) =>
              m.from +
              ":" +
              (m.type === "bin"
                ? "PNG " + Buffer.from(m.payload, "base64").length
                : m.payload.kind),
          )
          .join(" "),
      );
    process.exitCode = 1;
  } finally {
    await browser.close().catch(() => {});
    server.close();
  }
})();
