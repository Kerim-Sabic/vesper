/** Use two isolated Edge processes and capture only a disposable named test tab.
 * No mock of getDisplayMedia, no camera, no mic, no external network. */
const { chromium } = require("playwright-core");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const name = "Vesper test pattern " + Date.now(),
  clients = [],
  browsers = [];
async function launch(port) {
  const child = spawn(process.argv[2], ["--serve"], {
    windowsHide: true,
    env: {
      ...process.env,
      VESPER_TEST_MODE: "loopback",
      VESPER_PORT: String(port),
    },
  });
  clients.push(child);
  await once(child.stdout, "data");
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.BROWSER_EXE,
    args: [
      "--auto-select-tab-capture-source-by-title=" + name,
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
    ],
  });
  browsers.push(browser);
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    colorScheme: "dark",
  });
  const page = await context.newPage();
  page.setDefaultTimeout(18000);
  await page.goto("http://127.0.0.1:" + port + "/");
  await page.waitForSelector("#invite svg");
  return page;
}
(async () => {
  const a = await launch(39242),
    b = await launch(39243);
  const pattern = await a.context().newPage();
  await pattern.setViewportSize({ width: 3840, height: 2160 });
  await pattern.setContent(
    "<title>" +
      name +
      "</title><style>body{margin:0;color:#d5d9f0;background:#101022;font:24px monospace;padding:80px}b{display:block;font:64px system-ui;margin:20px 0 40px}p{color:#ac91ff}i{animation:move 6s linear infinite alternate;display:block;height:28px;background:#9f92fa;width:220px;position:absolute;top:75%}@keyframes move{to{transform:translateX(2300px)}}</style><b>Vesper • Browser tab capture</b><p>Readability test</p>" +
      "ABCDEFGHIJKLMNOPQRSTUVWXYZ — 0123456789<br>".repeat(24) +
      "<i></i>",
  );
  await pattern.click("body");
  await pattern.evaluate(async () => {
    const ctx = (window.patternAudio = new AudioContext());
    const tone = ctx.createOscillator(),
      gain = ctx.createGain();
    gain.gain.value = 0.08;
    tone.connect(gain).connect(ctx.destination);
    tone.start();
    await ctx.resume();
  });
  await a.bringToFront();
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
  await a.click("#quality");
  await a.check("#share-sound");
  await a.click("#quality-pane button");
  await a.click("#share");
  await a.waitForFunction(
    () =>
      document.querySelector("#screen-video").srcObject?.getVideoTracks()
        .length,
  );
  await a.waitForFunction(
    () => document.querySelector("#screen-video").videoWidth > 0,
  );
  await a.waitForTimeout(1000);
  const capture = await a.evaluate(() => {
    const track = document
      .querySelector("#screen-video")
      .srcObject.getVideoTracks()[0];
    const { width, height, displaySurface, frameRate } = track.getSettings();
    return {
      width,
      height,
      displaySurface,
      frameRate,
      bound: track.getCapabilities().width?.max,
      constraints: track.getConstraints(),
    };
  });
  console.log("Native capture", capture);
  assert.equal(capture.displaySurface, "browser");
  await b.waitForFunction(
    () => document.querySelector("#screen-video").videoWidth > 0,
  );
  await b.waitForTimeout(3500);
  const received = await b.evaluate(() => {
    const video = document.querySelector("#screen-video");
    const sound = document.querySelector("#sound");
    return {
      width: video.videoWidth,
      height: video.videoHeight,
      decoded: video.getVideoPlaybackQuality().totalVideoFrames,
      info: document.querySelector("#frame-stats").textContent,
      soundTrack: sound.srcObject?.getAudioTracks().length || 0,
      soundTime: sound.currentTime,
    };
  });
  console.log("Native receiver", received);
  assert.ok(received.decoded > 1);
  assert.ok(
    received.soundTrack === 1 && received.soundTime > 0,
    "Shared tab audio must play",
  );
  assert.deepEqual([capture.width, capture.height], [3840, 2160]);
  assert.deepEqual([received.width, received.height], [3840, 2160]);
  await b.screenshot({ path: "checks/tab-view.png" });
  await b.click(".lens-btn");
  await a.waitForSelector(".lens-chip.want");
  await a.click(".lens-chip");
  await b.waitForSelector(".lens-btn[aria-pressed=true]");
  const r = await b.locator("#screen-video").boundingBox();
  await b.mouse.click(r.x + r.width * 0.16, r.y + r.height * 0.38);
  await b.waitForSelector(".lens-card img");
  const crop = await b.evaluate(() => {
    const img = document.querySelector(".lens-card img");
    return [img.naturalWidth, img.naturalHeight];
  });
  assert.deepEqual(crop, [960, 600]);
  assert.equal(await b.locator("#messages .entry").count(), 0);
  await b.screenshot({ path: "checks/tab-detail.png" });
  await a.click(".lens-chip");
  await b.waitForSelector(".lens-card", { state: "hidden" });
  console.log("Live test tab crop", crop);
  await a.click("#quality");
  await a.selectOption("#resolution", "1080");
  await a.selectOption("#rate", "30");
  await a.click("#quality-pane button");
  await b.waitForFunction(
    () =>
      document.querySelector("#screen-video").videoWidth <= 1920 &&
      document.querySelector("#screen-video").videoWidth > 0,
  );
  const retuned = await b.evaluate(
    () => document.querySelector("#screen-video").videoWidth,
  );
  console.log("After retune", retuned);
  await pattern.close();
  await b.waitForSelector("#viewer", { state: "hidden" });
  fs.writeFileSync(
    "checks/tab.json",
    JSON.stringify(
      { capture, received, crop, retuned, stopWhenTabClosed: true },
      null,
      2,
    ),
  );
  console.log("PASS");
})()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(async () => {
    await Promise.all(browsers.map((b) => b.close()));
    for (const c of clients) c.kill();
  });
