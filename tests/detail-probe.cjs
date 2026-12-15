// Feasibility probe only. No capture of real desktops or internet access.
// Compare lossless PNG payloads on one synthetic 4K code workspace. Send
// the median crop via the existing file path and verify its received bytes.
const { chromium } = require("playwright-core");
const fs = require("node:fs"),
  path = require("node:path");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const executable = path.resolve(process.argv[2] || "dist/Vesper.exe");
const hash = (b) => crypto.createHash("sha256").update(b).digest("hex");
const children = [];
async function launch(port, browser) {
  const child = spawn(executable, ["--serve"], {
    windowsHide: true,
    env: {
      ...process.env,
      VESPER_PORT: String(port),
      VESPER_TEST_MODE: "loopback",
    },
  });
  children.push(child);
  await Promise.race([
    once(child.stdout, "data"),
    once(child, "exit").then(() => {
      throw Error("App exited during startup");
    }),
  ]);
  const p = await browser.newPage({
    viewport: { width: 1366, height: 768 },
    acceptDownloads: true,
  });
  await p.goto("http://127.0.0.1:" + port);
  await p.waitForSelector("#invite svg");
  return p;
}
async function run() {
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.BROWSER_EXE,
  });
  try {
    const a = await launch(39316, browser),
      b = await launch(39317, browser);
    const sources = ["src/media.rs", "src/session.rs", "src/files.rs"];
    const result = await a.evaluate(
      (panes) => {
        const c = document.createElement("canvas");
        c.width = 3840;
        c.height = 2160;
        const ctx = c.getContext("2d", { alpha: false });
        ctx.fillStyle = "#11141b";
        ctx.fillRect(0, 0, c.width, c.height);
        ctx.font = "18px Consolas,monospace";
        panes.forEach((source, i) => {
          ctx.save();
          ctx.translate(i * 1280, 0);
          ctx.beginPath();
          ctx.rect(0, 0, 1278, 2160);
          ctx.clip();
          source
            .split(/\r?\n/)
            .slice(0, 89)
            .forEach((line, j) => {
              ctx.fillStyle = "#7c879a";
              ctx.fillText(String(j + 1), 16, 24 + j * 24);
              ctx.fillStyle = line.trim().startsWith("//")
                ? "#90cfbb"
                : "#dce1e9";
              ctx.fillText(line, 60, 24 + j * 24);
            });
          ctx.restore();
        });
        const full = c.toDataURL().split(",")[1];
        const patches = [];
        for (const x of [60, 1340, 2620])
          for (const y of [48, 816, 1536]) {
            const crop = document.createElement("canvas");
            crop.width = 640;
            crop.height = 360;
            crop.getContext("2d").drawImage(c, x, y, 640, 360, 0, 0, 640, 360);
            patches.push({ x, y, encoded: crop.toDataURL().split(",")[1] });
          }
        return { full: atob(full).length, patches };
      },
      sources.map((f) => fs.readFileSync(f, "utf8")),
    );
    const crops = result.patches
      .map(({ x, y, encoded }) => ({
        x,
        y,
        data: Buffer.from(encoded, "base64"),
      }))
      .sort((a, b) => a.data.length - b.data.length);
    const median = crops[4].data;
    await a.click("#invite");
    await a.waitForFunction(() =>
      document.querySelector("#code").value.startsWith("V1-"),
    );
    await b.click("#join");
    await b.fill("#ticket", await a.inputValue("#code"));
    await b.click("#connect");
    await Promise.all(
      [a, b].map((p) =>
        p.waitForFunction(() =>
          document.querySelector("#status").textContent.includes("Direct"),
        ),
      ),
    );
    await a
      .locator("#file")
      .setInputFiles({
        name: "detail.png",
        mimeType: "image/png",
        buffer: median,
      });
    const link = b.locator("#messages .attachment").first();
    await link.waitFor({ state: "visible" });
    const [dl] = await Promise.all([b.waitForEvent("download"), link.click()]);
    const received = fs.readFileSync(await dl.path());
    assert.equal(hash(received), hash(median));
    assert.deepEqual(
      [received.readUInt32BE(16), received.readUInt32BE(20)],
      [640, 360],
    );
    const report = {
      date: new Date().toISOString(),
      executableSha256: hash(fs.readFileSync(executable)),
      sources,
      fullPngBytes: result.full,
      patches: crops.map((c) => ({ x: c.x, y: c.y, pngBytes: c.data.length })),
      medianPngBytes: median.length,
      ratio: result.full / median.length,
      receivedSha256: hash(received),
      match: true,
      scope:
        "One synthetic code screen. PNG payload sizes only. Two local app instances using file transfer. No live video bandwidth or latency measurement.",
    };
    fs.writeFileSync(
      "verification/detail-probe.json",
      JSON.stringify(report, null, 2) + "\n",
    );
    console.log(report);
  } finally {
    await browser.close();
    for (const child of children) child.kill();
  }
}
run().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
