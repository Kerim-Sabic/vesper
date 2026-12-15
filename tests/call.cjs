/* Run with Node and playwright-core. No access to the user's camera, mic or desktop. */
const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { createHash, randomBytes } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const [exe, mode = "loopback", kind = "canvas"] = process.argv.slice(2);
const statsName = mode + "-" + kind;
const port = { loopback: 39192, relay: 39194, online: 39196 }[mode];
const clients = [],
  browsers = [],
  errors = [];
const report = { mode, kind };
const hash = (b) => createHash("sha256").update(b).digest("hex");
const out = path.resolve("checks");
fs.mkdirSync(out, { recursive: true });
async function start(p) {
  const child = spawn(exe, ["--serve"], {
    windowsHide: true,
    env: { ...process.env, VESPER_TEST_MODE: mode, VESPER_PORT: String(p) },
  });
  clients.push(child);
  child.stderr.on("data", (b) => process.stderr.write(b));
  await Promise.race([
    once(child.stdout, "data"),
    once(child, "exit").then(() => {
      throw Error("Could not start Vesper");
    }),
  ]);
  const browser = await chromium.launch({
    headless: true,
    args: [
      "--use-fake-ui-for-media-stream",
      "--use-fake-device-for-media-stream",
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
      "--disable-backgrounding-occluded-windows",
    ],
    ...(process.env.BROWSER_EXE
      ? { executablePath: process.env.BROWSER_EXE }
      : {}),
  });
  browsers.push(browser);
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
    colorScheme: "dark",
    acceptDownloads: true,
  });
  page.setDefaultTimeout(19000);
  page.on("console", (m) => {
    if (
      m.type() === "error" ||
      m.type() === "warning" ||
      (process.env.VESPER_TRACE_MEDIA && m.text().startsWith("ICE"))
    )
      console.log("browser", p, m.type(), m.text().slice(0, 240));
  });
  page.on("pageerror", (e) => {
    console.log(e);
    errors.push(e.message);
  });
  await page.addInitScript((test) => {
    const Base = window.RTCPeerConnection;
    window.RTCPeerConnection = class extends Base {
      constructor(config) {
        super(config);
        window.pc = this;
        this.addEventListener("iceconnectionstatechange", () =>
          console.log("ICE", this.iceConnectionState),
        );
        this.addEventListener("icecandidate", (ev) =>
          console.log(
            "ICE candidate",
            ev.candidate?.type,
            ev.candidate?.protocol,
            ev.candidate?.sdpMid,
          ),
        );
        this.addEventListener("icecandidateerror", (ev) =>
          console.warn("ICE error", ev.errorCode, ev.errorText),
        );
        this.addEventListener("icegatheringstatechange", () =>
          console.log("ICE gathering", this.iceGatheringState),
        );
      }
    };
    window.captures = [];
    const real = navigator.mediaDevices.getUserMedia.bind(
      navigator.mediaDevices,
    );
    navigator.mediaDevices.getUserMedia = async (options) => {
      const st = await real(options);
      window.captures.push(...st.getTracks());
      return st;
    };
    if (test.startsWith("canvas"))
      navigator.mediaDevices.getDisplayMedia = async (opts) => {
        const c = document.createElement("canvas");
        c.width = test === "canvas5k" ? 5120 : 3840;
        c.height = test === "canvas5k" ? 2880 : 2160;
        const ctx = c.getContext("2d", { alpha: false });
        ctx.fillStyle = "#131725";
        ctx.fillRect(0, 0, c.width, c.height);
        ctx.fillStyle = "#c8bdff";
        ctx.font = "bold 104px system-ui";
        ctx.fillText("Vesper   /   Screen test", 180, 300);
        for (let i = 0; i < 24; i++) {
          ctx.fillStyle = i % 2 ? "#e1e5f7" : "#94e1ca";
          ctx.font = 14 + i + "px monospace";
          ctx.fillText(
            "Text sample " +
              (i + 1) +
              "    ABCDEFGHIJKLMNOPQRSTUVWXYZ    0123456789    abcdefghijklmnopqrstuvwxyz",
            180,
            450 + i * 60,
          );
        }
        for (let i = 0; i < 1024; i++) {
          ctx.fillStyle = i % 2 ? "#f1effc" : "#101015";
          ctx.fillRect(2420 + i, 460, 1, 1300);
        }
        const rate = test === "canvas60" ? 60 : 30;
        const stream = c.captureStream(rate);
        const tick = setInterval(
          () => {
            if (!stream.active) {
              clearInterval(tick);
              return;
            }
            ctx.fillStyle = "#131725";
            ctx.fillRect(0, 2010, 3840, 110);
            ctx.fillStyle = "#c8bdff";
            ctx.fillRect(Date.now() % 3400, 2040, 320, 35);
          },
          Math.floor(1000 / rate),
        );
        window.captures.push(...stream.getTracks());
        return stream;
      };
  }, kind);
  await page.goto("http://127.0.0.1:" + p + "/");
  await page.waitForSelector("#invite svg");
  return page;
}
async function stream(page, mid) {
  return page.evaluate(async (mid) => {
    const stats = await pc.getStats();
    return Array.from(stats.values())
      .filter((v) => v.type === "inbound-rtp" && String(v.mid) === String(mid))
      .map((v) => ({
        codec: stats.get(v.codecId)?.mimeType,
        rate: stats.get(v.codecId)?.clockRate,
        width: v.frameWidth,
        height: v.frameHeight,
        frames: v.framesDecoded,
        fps: v.framesPerSecond,
        packets: v.packetsReceived,
        samples: v.totalSamplesReceived,
        energy: v.totalAudioEnergy,
        bytes: v.bytesReceived,
        lost: v.packetsLost,
      }))[0];
  }, mid);
}
async function incoming(page, mid) {
  const deadline = Date.now() + 26000;
  let v;
  do {
    v = await stream(page, mid);
    if (
      v?.packets > 1 &&
      v.codec &&
      (mid === 0 ? v.samples > 2000 && v.energy > 0 : v.frames > 1)
    )
      return v;
    await page.waitForTimeout(175);
  } while (Date.now() < deadline);
  throw Error("Missing decoded media for mid " + mid + " " + JSON.stringify(v));
}
async function file(from, to, name, data) {
  const n = await to.locator("#messages .attachment").count();
  await from
    .locator("#file")
    .setInputFiles({
      name,
      mimeType: "application/octet-stream",
      buffer: data,
    });
  const other = to.locator("#messages .attachment").nth(n);
  await other.waitFor({ state: "visible", timeout: 40000 });
  assert.match(await other.textContent(), /Verified/);
  const [dl] = await Promise.all([to.waitForEvent("download"), other.click()]);
  assert.equal(dl.suggestedFilename(), name);
  const bytes = fs.readFileSync(await dl.path());
  assert.equal(hash(bytes), hash(data));
  return { bytes: bytes.length, digest: hash(bytes) };
}
async function main() {
  const [a, b] = await Promise.all([start(port), start(port + 1)]);
  await a.click("#settings");
  await a.fill("#name", "Alex");
  await a.selectOption("#voice-mode", "studio");
  await a.click("#settings-pane button[type=submit]");
  await a.click("#invite");
  await a.waitForFunction(
    () => document.querySelector("#code").value.startsWith("V1-"),
    null,
    { timeout: 25000 },
  );
  const code = await a.inputValue("#code");
  await b.click("#join");
  await b.fill("#ticket", code);
  await b.click("#connect");
  await Promise.all(
    [a, b].map((p) =>
      p.waitForFunction(
        () => window.pc?.connectionState === "connected",
        null,
        { timeout: 18000 },
      ),
    ),
  );
  console.log("ICE ready", mode);
  assert.equal(await b.textContent("#friend-label"), "Alex");
  assert.equal(await b.evaluate(() => window.captures.length), 0);
  const chat = "I can hear you. Can you share the test pattern?";
  await b.fill("#draft", chat);
  await b.press("#draft", "Enter");
  assert.equal(await a.locator("#messages p").textContent(), chat);
  await a.fill("#draft", "Sharing it now. Check the small text at 1:1.");
  await a.click("#send");
  await b.waitForFunction(
    () => document.querySelectorAll("#messages p").length === 2,
  );
  await Promise.all([a.click("#talk"), b.click("#mic")]);
  report.audio = await Promise.all([incoming(a, 0), incoming(b, 0)]);
  for (const stat of report.audio) {
    assert.equal(stat.rate, 48000);
    assert.match(stat.codec, /opus/i);
    assert.ok(stat.energy > 0);
  }
  console.log("two-way-audio", JSON.stringify(report.audio));
  await b.waitForFunction(
    () =>
      !document.querySelector("#voice").paused &&
      document.querySelector("#voice").currentTime > 0,
  );
  report.opus = await b.evaluate(() =>
    pc.remoteDescription.sdp
      .split("\r\n")
      .filter((s) => s.includes("maxaveragebitrate")),
  );
  await Promise.all([a.click("#cam"), b.click("#cam")]);
  report.camera = await Promise.all([incoming(a, 1), incoming(b, 1)]);
  for (const stat of report.camera)
    assert.ok(stat.width && stat.height && stat.frames > 1);
  console.log("cameras", JSON.stringify(report.camera));
  await a.click("#share");
  await b.waitForFunction(
    () => document.querySelector("#screen-video").videoWidth > 0,
    null,
    { timeout: 26000 },
  );
  const recv = await incoming(b, 2);
  await a.waitForFunction(
    () => document.querySelector("#frame-stats").textContent.includes("×"),
    null,
    { timeout: 25000 },
  );
  const samples = [];
  for (let i = 0; i < 6; i++) {
    await b.waitForTimeout(1000);
    samples.push(await stream(b, 2));
  }
  report.screen = {
    first: recv,
    samples,
    feedback: await a.textContent("#frame-stats"),
  };
  report.voiceDuringShare = await Promise.all([stream(a, 0), stream(b, 0)]);
  for (const [i, v] of report.voiceDuringShare.entries()) {
    assert.ok(
      v.packets > report.audio[i].packets + 30 &&
        v.energy > report.audio[i].energy,
      "Audio must continue during screen share",
    );
  }
  report.route = await b.textContent("#status span");
  report.firstFrameMs = await b.evaluate(
    () =>
      performance.getEntriesByName("vesper-first-screen-frame")[0]?.detail?.ms,
  );
  if (mode === "relay") {
    assert.match(report.route, /Relay/);
    if (kind.startsWith("canvas"))
      assert.ok(
        samples.some((v) => v.width > 0 && v.height > 0 && v.frames > 5),
        "Relayed video decodes with adaptive protection",
      );
  }
  console.log("video", JSON.stringify(report.screen), "route", report.route);
  await b.screenshot({ path: path.join(out, statsName + "-view.png") });
  await b.click("#zoom");
  assert.equal(await b.textContent("#zoom"), "Fit");
  await b.click("#zoom");
  await b.click("#fullscreen");
  await b.waitForFunction(() => document.fullscreenElement?.id === "viewer");
  await b.click("#fullscreen");
  await b.waitForFunction(() => !document.fullscreenElement);
  await a.click("#frame");
  const full = b.locator("#messages .attachment").first();
  await full.waitFor({ state: "visible", timeout: 30000 });
  const [frame] = await Promise.all([b.waitForEvent("download"), full.click()]);
  const img = fs.readFileSync(await frame.path());
  assert.equal(img.toString("ascii", 1, 4), "PNG");
  report.png = [img.readUInt32BE(16), img.readUInt32BE(20)];
  if (kind.startsWith("canvas"))
    assert.deepEqual(
      report.png,
      kind === "canvas5k" ? [5120, 2880] : [3840, 2160],
    );
  if (mode === "loopback" && kind.startsWith("canvas"))
    assert.ok(
      samples.some(
        (s) => s?.width === report.png[0] && s.height === report.png[1],
      ),
    );
  report.file = await file(
    b,
    a,
    "Vesper-č-test.bin",
    randomBytes(1024 * 1024 + 317),
  );
  console.log("files", report.png, report.file);
  await a.click("#share");
  await b.waitForSelector("#viewer", { state: "hidden" });
  await a.click("#mic");
  await b.waitForFunction(
    () => document.querySelector("#voice").srcObject === null,
  );
  await a.click("#mic");
  await b.waitForFunction(
    () => document.querySelector("#voice").srcObject !== null,
  );
  const left = Date.now();
  await b.click("#hangup");
  await Promise.all(
    [a, b].map((p) =>
      p.waitForSelector("#invite", { state: "visible", timeout: 6000 }),
    ),
  );
  report.hangupMs = Date.now() - left;
  for (const p of [a, b])
    assert.ok(
      await p.evaluate(() => captures.every((t) => t.readyState === "ended")),
    );
  report.teardown = true;
  if (mode === "loopback") {
    await b.click("#invite");
    await b.waitForFunction(() =>
      document.querySelector("#code").value.startsWith("V1-"),
    );
    const next = await b.inputValue("#code");
    assert.notEqual(next, code);
    await a.click("#join");
    await a.fill("#ticket", next);
    await a.click("#connect");
    await Promise.all(
      [a, b].map((p) =>
        p.waitForFunction(() => window.pc?.connectionState === "connected"),
      ),
    );
    assert.equal(await b.locator("#messages .entry").count(), 0);
    await a.evaluate(() => {
      navigator.mediaDevices.getUserMedia = () =>
        Promise.reject(new DOMException("Denied", "NotAllowedError"));
    });
    await a.click("#mic");
    await a.waitForFunction(() =>
      document.querySelector("#toast").textContent.includes("permission"),
    );
    assert.equal(await a.getAttribute("#mic", "aria-pressed"), "false");
    await b.click("#mic");
    await incoming(a, 0);
    await a.reload();
    await b.waitForSelector("#invite", { state: "visible", timeout: 6000 });
    assert.ok(
      await b.evaluate(() => captures.every((t) => t.readyState === "ended")),
    );
    report.secondCall = true;
    report.denialHandled = true;
  }
  assert.deepEqual(errors, []);
  console.log("PASS");
}
main()
  .catch(async (e) => {
    console.error(e.stack);
    for (const [i, browser] of browsers.entries()) {
      const p = browser.contexts()[0]?.pages()[0];
      if (!p) continue;
      console.log(
        "pairs",
        i,
        await p
          .evaluate(async () =>
            JSON.stringify(
              [...(await window.pc.getStats()).values()]
                .filter((v) => v.type === "candidate-pair")
                .map((v) => [
                  v.state,
                  v.requestsSent,
                  v.requestsReceived,
                  v.responsesReceived,
                ]),
            ),
          )
          .catch(() => "-"),
      );
      console.log(
        "state",
        i,
        await p
          .evaluate(() => ({
            ice: window.pc?.iceConnectionState,
            conn: window.pc?.connectionState,
            signal: window.pc?.signalingState,
            media: window.pc
              ?.getTransceivers()
              .map((t) => [t.mid, t.direction, t.currentDirection]),
            toast: document.querySelector("#toast")?.textContent,
            error: document.querySelector("#error")?.textContent,
          }))
          .catch(() => null),
      );
    }
    process.exitCode = 1;
  })
  .finally(async () => {
    fs.writeFileSync(
      path.join(out, statsName + ".json"),
      JSON.stringify(report, null, 2),
    );
    await Promise.all(browsers.map((b) => b.close()));
    for (const p of clients) p.kill();
  });
