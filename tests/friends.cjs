// Exercise the shipped pages + two separate Rust processes. No real devices.
const { chromium } = require("playwright-core");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const fs = require("node:fs"),
  assert = require("node:assert/strict");
const exe = require("node:path").resolve(process.argv[2]);
const mode = process.argv[3] || "loopback",
  clients = [],
  errors = [];
const ports = mode === "loopback" ? [39611, 39612] : [39613, 39614];
let browser;
const results = { mode };
async function launch(port) {
  const child = spawn(exe, ["--serve"], {
    windowsHide: true,
    env: { ...process.env, VESPER_PORT: String(port), VESPER_TEST_MODE: mode },
  });
  child.stderr.on("data", (d) => console.error(d.toString().slice(-300)));
  clients.push(child);
  await Promise.race([
    once(child.stdout, "data"),
    once(child, "exit").then(() => {
      throw Error("Vesper did not start");
    }),
  ]);
}
async function setup(port, i) {
  await launch(port);
  const page = await browser.newPage({
    viewport: i ? { width: 375, height: 740 } : { width: 1280, height: 800 },
    colorScheme: i ? "light" : "dark",
  });
  page.setDefaultTimeout(25000);
  page.on("pageerror", (e) => {
    errors.push(e.message);
    console.error(e.message);
  });
  page.on("console", (m) => {
    if (m.type() === "error") console.error(port, m.text().slice(0, 145));
  });
  await page.addInitScript(
    (name) => {
      if (location.protocol !== "http:") return;
      if (!localStorage.getItem("vesper.prefs"))
        localStorage.setItem("vesper.prefs", JSON.stringify({ name }));
      const Base = RTCPeerConnection,
        WS = WebSocket;
      window.WebSocket = class extends WS {
        constructor(url, ...args) {
          super(url, ...args);
          if (url.endsWith("/socket")) window.call = this;
        }
      };
      window.RTCPeerConnection = class extends Base {
        constructor(c) {
          super(c);
          window.pc = this;
          window.connections = (window.connections || 0) + 1;
        }
      };
      const gum = navigator.mediaDevices.getUserMedia.bind(
        navigator.mediaDevices,
      );
      window.devices = [];
      navigator.mediaDevices.getUserMedia = async (c) => {
        const r = await gum(c);
        devices.push(...r.getTracks());
        return r;
      };
      navigator.mediaDevices.getDisplayMedia = async () => {
        const c = document.createElement("canvas");
        c.width = 1920;
        c.height = 1080;
        const ctx = c.getContext("2d");
        ctx.fillStyle = "#212855";
        ctx.fillRect(0, 0, c.width, c.height);
        ctx.fillStyle = "#fff";
        ctx.font = "26px monospace";
        for (let i = 1; i < 32; i++)
          ctx.fillText(
            "Vesper   •   Screen detail   /   0123456789   at row " + i,
            240,
            34 * i,
          );
        const s = c.captureStream(24);
        devices.push(...s.getTracks());
        return s;
      };
    },
    i ? "Rae" : "Alex",
  );
  await page.goto("http://127.0.0.1:" + port + "/");
  await page.waitForSelector("#invite svg");
  return page;
}
async function main() {
  browser = await chromium.launch({
    headless: true,
    executablePath:
      process.env.BROWSER_EXE ||
      "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    args: [
      "--use-fake-ui-for-media-stream",
      "--use-fake-device-for-media-stream",
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
    ],
  });
  const pair = await Promise.all(ports.map(setup)),
    [a, b] = pair;
  const both = (f) => Promise.all(pair.map(f));
  const connected = (n) =>
    both((p) =>
      p.waitForFunction(
        (n) =>
          window.connections === n &&
          window.pc?.connectionState === "connected",
        n,
      ),
    );
  const idle = () =>
    both((p) => p.waitForSelector("#invite", { timeout: 9000 }));
  await a.click("#invite");
  await a.waitForFunction(
    () => document.querySelector("#code").value.length > 50,
  );
  await b.click("#join");
  await b.fill("#ticket", await a.inputValue("#code"));
  await b.click("#connect");
  await connected(1);
  console.log("First call connected");
  await a.click("#settings");
  await a.locator("#sound-volume").fill("30");
  assert.equal(
    await a.evaluate(() => document.querySelector("#sound").volume),
    0.3,
  );
  assert.equal(
    await a.evaluate(() => document.querySelector("#voice").volume),
    1,
  );
  await a.click("#settings-pane button[type=submit]");
  results.independentVolume = true;
  await a.click("#friends");
  await a.click("#offer");
  await b.waitForSelector("#friends.waiting");
  await b.click("#friends");
  assert.match(await b.innerText("#friend-key"), /[a-f0-9]{16}/);
  await b.click("#offer");
  await both((p) =>
    p.waitForFunction(
      () =>
        JSON.parse(localStorage.getItem("vesper.contacts.2") || "{}").contacts
          ?.length === 1,
    ),
  );
  results.mutualSave = true;
  console.log("Mutual save passed");
  await both((p) => p.click("#mic"));
  if (process.argv.includes("--upgrade")) {
    await both((p) =>
      p.waitForFunction(
        () => pc.getSenders().some((s) => s.track?.micChain?.ai === true),
        null,
        { timeout: 9000 },
      ),
    );
    console.log(
      "PASS both packaged microphones are sending the RNNoise worklet track",
    );
  }
  await a.click("#cam");
  await a.click("#share");
  await b.waitForFunction(
    () => document.querySelector("#screen-video").videoWidth > 0,
  );
  await both((p) => p.waitForSelector("#toast", { state: "hidden" }));
  await a.screenshot({ path: "checks/detail-sender.png" });
  await b.screenshot({ path: "checks/detail-viewer.png" });
  assert.equal(await a.getAttribute(".lens-chip", "aria-pressed"), "false");
  await a.click(".lens-chip");
  await b.waitForSelector(".lens-btn:not(.lens-wait)");
  await b.click(".lens-btn");
  await b.click("#screen-video");
  await b.waitForSelector(".lens-card img", { timeout: 12000 });
  results.losslessDetail = await b.evaluate(() => {
    const img = document.querySelector(".lens-card img");
    return [img.naturalWidth, img.naturalHeight];
  });
  assert.ok(results.losslessDetail[0] > 0);
  assert.equal(await b.locator("#messages .entry").count(), 0);
  await b.screenshot({ path: "checks/detail-small.png" });
  await a.click(".lens-chip");
  await b.waitForSelector(".lens-card", { state: "hidden", timeout: 3000 });
  console.log(
    "Permission, image, no chat entry and revocation passed",
    results.losslessDetail,
  );
  await a.fill("#draft", "Keep this conversation");
  await a.press("#draft", "Enter");
  await b.waitForFunction(
    () =>
      document.querySelector("#messages p")?.textContent ===
      "Keep this conversation",
  );
  const recoveryStart = Date.now();
  // Simulate the browser's connection failure callback. Rust must actually
  // tear down the QUIC link and authenticate a second connection and new PC.
  await a.evaluate(() => {
    Object.defineProperty(window.pc, "connectionState", { value: "failed" });
    pc.dispatchEvent(new Event("connectionstatechange"));
  });
  await connected(2);
  results.recoveryMs = Date.now() - recoveryStart;
  await both(async (p) => {
    assert.ok(
      await p.evaluate(
        () =>
          devices.length > 0 && devices.every((t) => t.readyState === "ended"),
      ),
    );
    for (const id of ["mic", "cam", "share"])
      assert.equal(await p.getAttribute("#" + id, "aria-pressed"), "false");
    assert.equal(await p.textContent("#messages p"), "Keep this conversation");
  });
  await a.click("#mic");
  await b.waitForFunction(() => !!document.querySelector("#voice").srcObject);
  await b.evaluate(() =>
    window.call.send(
      JSON.stringify({ type: "health", loss: 0.12, jitter: 0.16 }),
    ),
  );
  await a.waitForFunction(
    () =>
      document.querySelector("#preset-name").textContent.includes("reduced") ||
      document.querySelector("#preset-name").textContent.includes("bandwidth"),
  );
  results.adaptedToInjectedLoss = true;
  console.log(
    "Reconnected with all capture stopped; quality feedback reached sender",
  );
  await b.click("#hangup");
  await idle();
  // Reopen both listeners from persisted identities in the same browser profiles.
  await both((p) => p.goto("about:blank"));
  await Promise.all(
    clients.splice(0).map(async (child) => {
      const done = once(child, "exit");
      child.kill();
      await done;
    }),
  );
  await Promise.all(ports.map(launch));
  await both((p, i) => p.goto("http://127.0.0.1:" + ports[i] + "/"));
  results.restartedBoth = true;
  assert.equal(
    await a.evaluate(() => document.querySelector("#sound").volume),
    0.3,
  );
  await both((p) => p.waitForSelector("#invite svg"));
  async function dial(from, to) {
    await from.click("#friends");
    await from.waitForSelector(".call-friend:enabled");
    await from.screenshot({
      path: "checks/friends-" + (from === a ? "wide" : "small") + ".png",
    });
    await from.click(".call-friend");
    await to.waitForSelector("#answer");
    assert.equal(await to.evaluate(() => window.devices.length), 0);
  }
  if (process.argv.includes("--upgrade"))
    await require("./upgrade.cjs").offline(a, b);
  await dial(a, b);
  await b.screenshot({ path: "checks/incoming-small.png" });
  await b.click("#reject");
  await a.waitForSelector("#dialog", { state: "hidden" });
  results.declined = true;
  await dial(a, b);
  await a.click("#reject");
  await b.waitForSelector("#dialog", { state: "hidden", timeout: 6500 });
  results.callerCancelled = true;
  await dial(b, a);
  await a.click("#answer");
  await connected(1);
  assert.equal(await a.locator("#messages .entry").count(), 0);
  if (process.argv.includes("--upgrade"))
    await require("./upgrade.cjs").transfer(a, b);
  results.repeatWithoutInvite = true;
  await b.evaluate(() => window.call.send(JSON.stringify({ type: "recover" })));
  await connected(process.argv.includes("--upgrade") ? 3 : 2);
  results.savedReconnected = true;
  console.log(
    "Repeat call and decline passed after stopping and restarting both apps",
  );
  await a.click("#hangup");
  await idle();
  await b.click("#friends");
  b.once("dialog", (d) => d.accept());
  await b.click(".contact .icon");
  assert.equal(await b.locator(".contact").count(), 0);
  await b.click("#close");
  await a.click("#friends");
  await a.click(".call-friend");
  await a.waitForSelector("#dialog", { state: "hidden" });
  assert.equal(await b.isVisible("#answer"), false);
  results.forgottenBlocked = true;
  assert.deepEqual(errors, []);
  fs.writeFileSync(
    "checks/friends-" + mode + ".json",
    JSON.stringify(results, null, 2),
  );
  console.log("PASS", results);
}
main()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(async () => {
    await browser?.close();
    for (const c of clients) c.kill();
  });
