// Windows GPU encode + actual Iroh stream + Edge decoder and viewer.
// Every preview is forced to use FFmpeg testsrc2. Never shares a desktop.
const { chromium } = require("playwright-core"),
  { once } = require("node:events"),
  { spawn } = require("node:child_process");
const assert = require("node:assert/strict");
const children = [],
  errors = [];
let browser;
async function page(port) {
  const proc = spawn(process.argv[2], ["--serve"], {
    windowsHide: true,
    env: {
      ...process.env,
      VESPER_PORT: String(port),
      VESPER_TEST_MODE: "loopback",
      VESPER_GPU_TEST: "1",
    },
  });
  children.push(proc);
  await once(proc.stdout, "data");
  const p = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  p.setDefaultTimeout(16000);
  p.on("pageerror", (err) => {
    console.error(err);
    errors.push(err.message);
  });
  p.on("console", (msg) => {
    if (msg.type() === "error") console.error(msg.text().slice(0, 160));
  });
  await p.addInitScript(() => {
    const WS = WebSocket;
    window.nativeMessages = [];
    window.WebSocket = class extends WS {
      constructor(...args) {
        super(...args);
        this.addEventListener("message", (e) => {
          if (typeof e.data === "string" && JSON.parse(e.data).type === "gpu")
            nativeMessages.push(JSON.parse(e.data));
        });
      }
      send(data) {
        if (typeof data === "string" && this.url.endsWith("/socket")) {
          const m = JSON.parse(data);
          if (m.type === "gpu" && m.op === "preview") {
            if (
              !nativeMessages.find((x) => x.kind === "probe" && x.test === true)
            )
              throw Error("Synthetic mode not available");
            data = JSON.stringify({
              ...m,
              test: true,
              testScale: m.resolution === "720",
            });
          }
        }
        super.send(data);
      }
    };
  });
  await p.goto("http://127.0.0.1:" + port + "/");
  await p.waitForSelector("#invite svg");
  return p;
}
(async () => {
  browser = await chromium.launch({
    executablePath:
      process.env.BROWSER_EXE ||
      "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    headless: true,
    args: [
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
      "--disable-backgrounding-occluded-windows",
    ],
  });
  const [a, b] = await Promise.all([page(39375), page(39376)]);
  await a.click("#invite");
  await a.waitForFunction(() =>
    document.querySelector("#code").value.startsWith("V1-"),
  );
  await b.click("#join");
  await b.fill("#ticket", await a.inputValue("#code"));
  await b.click("#connect");
  await a.waitForFunction(() =>
    document.querySelector("#status").textContent.includes("Direct"),
  );
  const engine = process.argv[3] || "nvidia";
  const cases =
    engine === "nvidia" || process.argv.includes("--targets")
      ? [
          ["4k", "60", 3840, 2160],
          ["1440", "120", 2560, 1440],
          ["720", "30", 1280, 720],
        ]
      : [["1080", "60", 1920, 1080]];
  const misses = [];
  for (const [res, fps, w, h] of cases) {
    await a.click("#quality");
    await a.selectOption("#engine", engine);
    await a.selectOption("#resolution", res);
    await a.selectOption("#rate", fps);
    await a.click("#quality-pane button");
    await a.click("#share");
    try {
      await a.click(".gpu-display >> nth=0");
      await a.waitForSelector(".gpu-dialog button.primary:enabled");
      assert.ok(
        await a.evaluate(
          () => nativeMessages.filter((m) => m.kind === "preview").at(-1)?.test,
        ),
      );
      assert.equal(await b.isVisible("#viewer"), false);
      const preview = a.locator(".gpu-preview video");
      assert.deepEqual(
        await preview.evaluate((v) => [v.videoWidth, v.videoHeight]),
        [w, h],
      );
      if (res === "720") {
        console.log("Scale preview", await a.textContent(".gpu-info"));
        await a.screenshot({
          path:
            engine === "nvidia"
              ? "checks/scale-preview.png"
              : "checks/scale-preview-" + engine + ".png",
        });
      }
      if (res === "4k") {
        const before = await a.evaluate(
          () =>
            nativeMessages.filter((m) => m.kind === "preview").at(-1).session,
        );
        await a.evaluate(() => {
          document.querySelector(".gpu-display").click();
          if (!document.querySelector(".gpu-dialog button.primary").disabled)
            throw Error("Fresh confirmation was not required");
        });
        await a.waitForSelector(".gpu-dialog button.primary:enabled");
        assert.notEqual(
          await a.evaluate(
            () =>
              nativeMessages.filter((m) => m.kind === "preview").at(-1).session,
          ),
          before,
        );
        assert.equal(await b.isVisible("#viewer"), false);
      }
      await a.click(".gpu-dialog button.primary");
      await b.waitForFunction(
        (w) => document.querySelector("#screen-video").videoWidth === w,
        w,
      );
      await b.waitForTimeout(1700);
      const playback = await b.evaluate(async () => {
        const v = document.querySelector("#screen-video");
        let previous = v.getVideoPlaybackQuality().totalVideoFrames,
          start = performance.now(),
          rates = [];
        for (let i = 0; i < 6; i++) {
          await new Promise((r) => setTimeout(r, 1000));
          let frames = v.getVideoPlaybackQuality().totalVideoFrames,
            now = performance.now();
          rates.push(Math.round(((frames - previous) * 1000) / (now - start)));
          previous = frames;
          start = now;
        }
        return {
          width: v.videoWidth,
          height: v.videoHeight,
          rates,
          receiver: document.querySelector("#frame-stats").textContent,
        };
      });
      assert.equal(playback.height, h);
      assert.ok(playback.rates.some((x) => x > 0));
      const avg =
        playback.rates.reduce((sum, n) => sum + n, 0) / playback.rates.length;
      if (Math.abs(avg - Number(fps)) > Number(fps) * 0.08)
        misses.push({ res, fps, actual: avg });
      console.log({
        res,
        fps,
        ...playback,
        encoder: await a.textContent("#native-sent"),
        viaSystemMemory: await a.evaluate(
          (e) =>
            nativeMessages.filter((m) => m.kind === "probe").at(-1).copy[e],
          engine,
        ),
        sender: await a.textContent("#frame-stats"),
      });
      const tag = (engine === "nvidia" ? "" : engine + "-") + res;
      await b.screenshot({ path: "checks/native-" + tag + ".png" });
      await a.screenshot({ path: "checks/native-presenter-" + tag + ".png" });
      await a.click("#native-stop");
      await b.waitForSelector("#viewer", { state: "hidden" });
    } catch (e) {
      console.log(
        await a.evaluate(() => nativeMessages.slice(-3)),
        await a.textContent(".gpu-lead"),
      );
      throw e;
    }
  }
  assert.deepEqual(errors, []);
  assert.deepEqual(misses, [], "Mean viewer fps outside ±8%");
  console.log("PASS", engine, "hardware call, preview gate, playback and stop");
})()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(async () => {
    await browser?.close();
    for (const c of children) c.kill();
  });
