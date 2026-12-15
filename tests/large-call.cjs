// Optional local soak. Set TEMP and TMP to a volume with at least 7 GiB
// free. Playwright owns a fresh, temporary on-disk Edge profile. Only the
// destination picker is replaced. No external peer or physical audio device.
const { chromium } = require("playwright-core");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { statfsSync } = require("node:fs");
const { createHash } = require("node:crypto");
const assert = require("node:assert/strict");
const path = require("node:path");
const os = require("node:os");
const block = 4 * 1024 * 1024,
  repeats = 1024,
  tail = 379;
const total = block * repeats + tail;
const children = [],
  errors = [];
let context;
async function open(port) {
  const proc = spawn(path.resolve(process.argv[2]), ["--serve"], {
    windowsHide: true,
    env: {
      ...process.env,
      VESPER_TEST_MODE: "loopback",
      VESPER_PORT: String(port),
    },
  });
  children.push(proc);
  await once(proc.stdout, "data");
  const p = await context.newPage();
  p.on("pageerror", (e) => errors.push(e.message));
  await p.addInitScript(() => {
    const PC = window.RTCPeerConnection;
    window.RTCPeerConnection = class extends PC {
      constructor(...args) {
        super(...args);
        window.peer = this;
      }
    };
    window.showSaveFilePicker = async ({ suggestedName }) => {
      const dir = await navigator.storage.getDirectory();
      window.saved = await dir.getFileHandle(suggestedName, { create: true });
      return window.saved;
    };
  });
  await p.goto("http://127.0.0.1:" + port + "/");
  await p.waitForSelector("#invite svg");
  return p;
}
async function voice(p) {
  return p.evaluate(async () => {
    for (const s of (await peer.getStats()).values()) {
      if (s.type === "inbound-rtp" && s.kind === "audio")
        return [s.packetsReceived, s.totalAudioEnergy];
    }
    return [0, 0];
  });
}
async function main() {
  const fs = statfsSync(os.tmpdir());
  assert.ok(
    fs.bavail * fs.bsize > 7 * 1024 ** 3,
    "Insufficient space on TEMP volume",
  );
  context = await chromium.launchPersistentContext("", {
    headless: true,
    executablePath:
      process.env.BROWSER_EXE ||
      "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    args: [
      "--use-fake-device-for-media-stream",
      "--use-fake-ui-for-media-stream",
      "--disable-background-timer-throttling",
      "--disable-renderer-backgrounding",
      "--disable-backgrounding-occluded-windows",
    ],
  });
  const pages = await Promise.all([open(39181), open(39182)]),
    [a, b] = pages;
  await a.click("#invite");
  await a.waitForFunction(() =>
    document.querySelector("#code").value.startsWith("V1-"),
  );
  await b.click("#join");
  await b.fill("#ticket", await a.inputValue("#code"));
  await b.click("#connect");
  await Promise.all(
    pages.map(async (p) => {
      await p.waitForFunction(
        () => window.peer?.connectionState === "connected",
      );
      await p.click("#mic");
      await p.waitForFunction(() =>
        peer.getSenders().some((s) => s.track?.micChain?.ai),
      );
    }),
  );
  const quota = await b.evaluate(
    async () => (await navigator.storage.estimate()).quota,
  );
  assert.ok(quota > total, "Insufficient browser storage quota");
  const bytes = Buffer.alloc(block);
  for (let n = 0; n < block; n += 311) bytes[n] = (n * 13 + 51) % 251;
  const last = Buffer.alloc(tail, 0x5a);
  const hash = createHash("sha256");
  for (let i = 0; i < repeats; i++) hash.update(bytes);
  const sha = hash.update(last).digest("hex");
  const digest = (b) => createHash("sha256").update(b).digest("hex");
  // Reuse one blob. Neither the source nor the readback needs a 4 GiB array.
  const offered = await a.evaluate(
    ({ block, repeats, tail }) => {
      const piece = new Uint8Array(block);
      for (let n = 0; n < block; n += 311) piece[n] = (n * 13 + 51) % 251;
      const file = new File(
        [
          ...Array(repeats).fill(new Blob([piece])),
          new Uint8Array(tail).fill(0x5a),
        ],
        "long-recording.bin",
      );
      const dt = new DataTransfer();
      dt.items.add(file);
      const input = document.querySelector("#file");
      input.files = dt.files;
      input.dispatchEvent(new Event("change"));
      return file.size;
    },
    { block, repeats, tail },
  );
  assert.equal(offered, total);
  const card = (p) => p.locator("#messages .xfer");
  await card(b).getByRole("button", { name: /Save/ }).click();
  const start = Date.now();
  const first = await Promise.all(pages.map(voice));
  let previous = first;
  console.log("Streaming", total, "bytes during two-way Opus", first);
  for (;;) {
    await b
      .waitForFunction(
        () =>
          ["done", "failed", "cancelled"].includes(
            document.querySelector("#messages .xfer")?.dataset.state,
          ),
        null,
        { timeout: 12000 },
      )
      .catch((e) => {
        if (e.name !== "TimeoutError") throw e;
      });
    const state = await card(b).getAttribute("data-state");
    const text = await card(b).locator(".xfer-status").textContent();
    const now = await Promise.all(pages.map(voice));
    console.log(
      Math.round((Date.now() - start) / 1000),
      "s",
      text,
      now.map((pair) => pair[0]),
    );
    if (state === "done") break;
    assert.equal(state, "running", text);
    assert.ok(Date.now() - start < 550000, "Transfer timeout");
    assert.ok(
      now.every(
        ([packets, energy], i) =>
          packets > previous[i][0] && energy > previous[i][1],
      ),
      "Opus stopped during transfer",
    );
    previous = now;
  }
  await a.waitForSelector('#messages .xfer[data-state="done"]');
  assert.ok((await card(a).textContent()).includes(sha.slice(0, 12)));
  const result = await b.evaluate(
    async ({ block, total, baseSha, endSha }) => {
      const f = await saved.getFile();
      if (f.size !== total) throw Error("Unexpected size " + f.size);
      let verified = 0;
      for (let i = 0; i < f.size; i += block) {
        const buf = await f.slice(i, i + block).arrayBuffer();
        const sum = Array.from(
          new Uint8Array(await crypto.subtle.digest("SHA-256", buf)),
          (x) => x.toString(16).padStart(2, "0"),
        ).join("");
        if (sum !== (buf.byteLength === block ? baseSha : endSha))
          throw Error("Digest mismatch at " + i);
        verified += buf.byteLength;
      }
      return verified;
    },
    { block, total, baseSha: digest(bytes), endSha: digest(last) },
  );
  assert.equal(result, total);
  assert.deepEqual(errors, []);
  console.log(
    "PASS disk readback, SHA-256, voice in both directions",
    result,
    sha,
  );
}
main()
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(async () => {
    await context?.close();
    for (const proc of children) proc.kill();
  });
