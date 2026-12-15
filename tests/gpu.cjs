/** Native GPU share, synthetic end to end (no desktop capture, no network).
 *
 *  1. Rust: tests/gpu/frames.rs runs the real src/gpu.rs encoder path on an
 *     FFmpeg testsrc2 source and writes wire frames to a file.
 *  2. Edge: web/gpu.js receives those exact frames at their real rate, in
 *     order, reordered, and with a lost frame, decodes them with WebCodecs and
 *     plays them as a video track.
 *
 *  node tests/gpu.cjs <4k60.bin> <1440p120.bin>
 *  (BROWSER_EXE may point at another Chromium; default is Edge.)
 */
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");

const WEB = path.join(__dirname, "..", "web");
const EDGE =
  process.env.BROWSER_EXE ||
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
const streams = process.argv.slice(2);
assert.equal(
  streams.length,
  2,
  "usage: node tests/gpu.cjs <4k60.bin> <1440p120.bin>",
);

const PAGE = `<!doctype html><meta charset=utf-8><link rel=stylesheet href=/app.css><link rel=stylesheet href=/gpu.css>
<body data-theme=dark><video id=v muted autoplay playsinline></video><script type=module>
import { createGPU, parseFrame } from "/gpu.js";
const sent = [], notes = [];
let refreshed = 0;
const gpu = createGPU({ send: (m) => (sent.push(m), true), notify: (t) => notes.push(t), media: {}, prefs: { engine: "nvidia", rate: "60", resolution: "source" }, refresh: () => refreshed++ });
async function load(name) {
  const b = new Uint8Array(await (await fetch("/stream/" + name)).arrayBuffer());
  const frames = [];
  for (let i = 0; i < b.length; ) {
    const n = new DataView(b.buffer, i, 4).getUint32(0);
    frames.push(b.slice(i + 4, i + 4 + n).buffer);
    i += 4 + n;
  }
  return frames;
}
window.T = {
  gpu, sent, notes, parseFrame,
  async play(name, mode) {
    const frames = await load(name);
    gpu.close(); // each replay is a new call
    window.lastFrame = frames.at(-1);
    const fps = parseFrame(frames[0]).fps;
    let order = frames.map((_, i) => i);
    if (mode === "reorder") for (let i = 0; i + 1 < order.length; i += 2) [order[i], order[i + 1]] = [order[i + 1], order[i]];
    if (mode === "loss") order = order.filter((i) => i !== 30);
    const v = document.getElementById("v");
    const start = performance.now();
    let attached = false, telemetry = null;
    for (let k = 0; k < order.length; k++) {
      const due = start + (k * 1000) / fps;
      while (performance.now() < due) await new Promise((r) => setTimeout(r, Math.max(0, due - performance.now() - 1)));
      gpu.receive(frames[order[k]]);
      if (!attached && gpu.remote) { v.srcObject = new MediaStream([gpu.remote]); attached = true; }
      if (k === Math.floor(order.length * 0.8)) telemetry = gpu.received;
    }
    await new Promise((r) => setTimeout(r, 400));
    const s = gpu.stats.receiver;
    return { frames: frames.length, fps, playSeconds: (performance.now() - start) / 1000, width: v.videoWidth, height: v.videoHeight, telemetry, ...s };
  },
  end() {
    const f = new Uint8Array(24); f.set([255, 254, 1, 2]); new DataView(f.buffer).setUint16(22, 7);
    return gpu.receive(f.buffer);
  },
};
</script>`;

function serve() {
  const types = { ".js": "text/javascript", ".css": "text/css" };
  return new Promise((done) => {
    const s = http.createServer((req, res) => {
      const u = new URL(req.url, "http://x").pathname;
      if (u === "/") {
        res.writeHead(200, { "content-type": "text/html" });
        return res.end(PAGE);
      }
      let file;
      if (u.startsWith("/stream/")) file = streams[Number(u.slice(8))];
      else file = path.join(WEB, path.normalize(u.slice(1)));
      if (
        !file ||
        (!file.startsWith(WEB) && !streams.includes(file)) ||
        !fs.existsSync(file)
      ) {
        res.writeHead(404);
        return res.end();
      }
      res.writeHead(200, {
        "content-type": types[path.extname(file)] || "application/octet-stream",
      });
      fs.createReadStream(file).pipe(res);
    });
    s.listen(0, "127.0.0.1", () => done(s));
  });
}

(async () => {
  const server = await serve();
  const browser = await chromium.launch({
    headless: true,
    executablePath: EDGE,
    args: [
      "--enable-gpu",
      "--ignore-gpu-blocklist",
      "--disable-background-timer-throttling",
    ],
  });
  const results = {};
  try {
    const page = await browser.newPage({
      viewport: { width: 1280, height: 800 },
    });
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.setDefaultTimeout(60000);
    await page.goto("http://127.0.0.1:" + server.address().port + "/");
    await page.waitForFunction(() => window.T);

    // malformed input is refused
    const bad = await page.evaluate(() => {
      const mk = (bytes) => new Uint8Array(bytes).buffer;
      return [
        T.gpu.receive(mk([255, 255, 1, 0])),
        T.gpu.receive(mk(new Array(24).fill(0))),
        T.gpu.receive(mk([255, 254, 2, 1, ...new Array(30).fill(0)])),
        T.gpu.receive(mk([255, 254, 1, 1, ...new Array(20).fill(0)])),
        T.gpu.receive("x"),
      ];
    });
    assert.deepEqual(
      bad,
      [false, false, false, false, false],
      "malformed frames refused",
    );

    for (const [name, mode, w, h] of [
      [0, "order", 3840, 2160],
      [1, "order", 2560, 1440],
      [1, "reorder", 2560, 1440],
      [1, "loss", 2560, 1440],
    ]) {
      const r = await page.evaluate(
        ([n, m]) => T.play(String(n), m),
        [name, mode],
      );
      const label = w + "x" + h + "@" + r.fps + " " + mode;
      results[label] = r;
      console.log(label, JSON.stringify(r));
      assert.deepEqual(
        [r.width, r.height],
        [w, h],
        label + ": track plays at full size",
      );
      assert.equal(r.errors, 0, label + ": no decoder errors");
      // telemetry getter for the app: what the viewer really gets
      assert.deepEqual(
        [r.telemetry.width, r.telemetry.height],
        [w, h],
        label + ": telemetry size",
      );
      assert.match(
        r.telemetry.codec,
        /^avc1\.64/,
        label + ": telemetry codec is H.264 High",
      );
      assert.ok(
        r.telemetry.mbps > 20 && r.telemetry.mbps < 80,
        label + ": telemetry Mbps " + r.telemetry.mbps,
      );
      if (mode !== "loss")
        assert.ok(
          Math.abs(r.telemetry.fps - r.fps) <= r.fps * 0.1,
          label + ": telemetry fps " + r.telemetry.fps,
        );
      if (mode === "loss") {
        // frame 30 lost: the rest of that second is skipped, decoding resumes at the next IDR
        assert.ok(
          r.decoded >= r.frames - r.fps - 2 && r.decoded <= r.frames - 1,
          label + ": resumes at the next IDR",
        );
      } else {
        assert.ok(
          r.decoded >= r.frames - 2,
          label + ": every frame decoded (" + r.decoded + "/" + r.frames + ")",
        );
      }
      assert.ok(await page.evaluate(() => T.end()), "end marker accepted");
      assert.equal(
        await page.evaluate(() => T.gpu.receive(lastFrame)),
        false,
        "late frame after stop refused",
      );
      assert.equal(
        await page.evaluate(() => T.gpu.remote),
        null,
        "end marker closes the remote track",
      );
      assert.equal(
        await page.evaluate(() => T.gpu.received),
        null,
        "no telemetry after the end",
      );
    }
    assert.deepEqual(errors, [], "page errors");
    fs.writeFileSync(
      path.join(__dirname, "..", "checks", "gpu.json"),
      JSON.stringify(results, null, 2),
    );
    console.log("PASS");
  } catch (e) {
    console.error(e);
    process.exitCode = 1;
  } finally {
    await browser.close();
    server.close();
  }
})();
