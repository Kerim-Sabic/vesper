// Additional two-process checks called by friends.cjs --upgrade.
// The file picker is answered with a real, private browser disk file.
const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { randomUUID } = require("node:crypto");

async function openHistory(p) {
  await p.click("#friends");
  await p.click(".message-friend");
  await p.waitForSelector("#history-list > *");
}
exports.transfer = async (a, b) => {
  await b.evaluate(() => {
    window.showSaveFilePicker = async ({ suggestedName }) => {
      const dir = await navigator.storage.getDirectory();
      return (window.target = await dir.getFileHandle(suggestedName, {
        create: true,
      }));
    };
    document.body.classList.remove("no-panel");
  });
  const n = 68 * 1024 * 1024 + 379;
  const bytes = Buffer.alloc(n);
  for (let i = 0; i < n; i += 8191) bytes[i] = i % 251;
  const sha = createHash("sha256").update(bytes).digest("hex");
  const name = "Midnight-archive.bin";
  // Generate the file in-page, avoiding the automation protocol's 50 MiB cap.
  await a.evaluate(
    ({ n, name }) => {
      const bytes = new Uint8Array(n);
      for (let i = 0; i < n; i += 8191) bytes[i] = i % 251;
      const dt = new DataTransfer();
      dt.items.add(new File([bytes], name));
      document.querySelector("#file").files = dt.files;
      document.querySelector("#file").dispatchEvent(new Event("change"));
    },
    { n, name },
  );
  const btn = (p, name) =>
    p.locator("#messages .xfer button").filter({ hasText: name });
  await btn(b, "Save").click();
  await a.waitForFunction(
    () =>
      parseFloat(document.querySelector("#messages .xfer-bar i")?.style.width) >
      0,
  );
  await btn(a, "Pause").click();
  await btn(a, "Resume").waitFor();
  await b.waitForFunction(() =>
    document.querySelector("#messages .xfer")?.textContent.includes("Paused"),
  );
  await a.fill("#draft", "While paused");
  await a.press("#draft", "Enter");
  await b.waitForFunction(
    () => document.querySelector("#messages p")?.textContent === "While paused",
  );
  // Interrupt the actual transport mid-transfer. Both processes must wait
  // for the sender and reuse the same output file after reconnect.
  await a.evaluate(() => window.call.send(JSON.stringify({ type: "recover" })));
  for (const p of [a, b]) {
    await p.waitForFunction(
      () =>
        window.connections === 2 && window.pc?.connectionState === "connected",
    );
    await p.waitForSelector('#messages .xfer[data-state="interrupted"]');
  }
  const progress = () =>
    b
      .locator("#messages .xfer-bar i")
      .evaluate((el) => parseFloat(el.style.width));
  const paused = await progress();
  assert.ok(paused > 0 && paused < 100);
  await b.waitForTimeout(500);
  assert.equal(await progress(), paused);
  console.log(
    "PASS mid-file call recovery waits for manual Resume at",
    paused,
    "%",
  );
  await btn(a, "Resume").click();
  await a.waitForFunction(
    () =>
      document
        .querySelector("#messages .xfer")
        ?.textContent.includes("Verified"),
    null,
    { timeout: 100000 },
  );
  const actual = await b.evaluate(async () => {
    const f = await target.getFile();
    return Array.from(
      new Uint8Array(
        await crypto.subtle.digest("SHA-256", await f.arrayBuffer()),
      ),
    )
      .map((x) => x.toString(16).padStart(2, "0"))
      .join("");
  });
  assert.equal(actual, sha);
  console.log("PASS disk, pause, chat, resume, verified", n, sha);
  await openHistory(b);
  await b.fill("#history-search", "night-arch");
  await b.waitForSelector("#history-list code");
  assert.equal(await b.innerText("#history-list code"), sha);
  assert.equal(await b.locator("#history-list article").count(), 1);
  await b.screenshot({ path: "checks/history-files.png" });
  await b.click("#close");
};
exports.offline = async (a, b) => {
  const back = b.url();
  await b.goto("about:blank");
  await openHistory(a);
  const text = "Ready for a call tonight? · " + randomUUID().slice(0, 8);
  await a.fill("#history-draft", text);
  await a.press("#history-draft", "Enter");
  await a.waitForFunction(() =>
    document.querySelector("#history-list").textContent.includes("Queued"),
  );
  await a.reload();
  await openHistory(a);
  assert.ok((await a.innerText("#history-list")).includes(text));
  const encrypted = await a.evaluate(async (text) => {
    const dbs = await indexedDB.databases();
    const db = await new Promise((r) => {
      const req = indexedDB.open(
        dbs.find((d) => d.name.startsWith("vesper.history.")).name,
      );
      req.onsuccess = () => r(req.result);
    });
    const data = await new Promise((r) => {
      const req = db.transaction("mail").objectStore("mail").getAll();
      req.onsuccess = () => r(req.result);
    });
    return (
      data.length > 0 &&
      data.every(
        (x) =>
          x.cipher instanceof ArrayBuffer &&
          x.iv.byteLength === 12 &&
          !JSON.stringify(x).includes(text) &&
          !new TextDecoder().decode(x.cipher).includes(text),
      ) &&
      !JSON.stringify(localStorage).includes(text)
    );
  }, text);
  assert.ok(encrypted);
  await b.goto(back);
  await openHistory(b);
  await b.waitForFunction(
    (t) => document.querySelector("#history-list").textContent.includes(t),
    text,
    { timeout: 50000 },
  );
  await a.waitForFunction(
    () =>
      !document.querySelector("#history-list").textContent.includes("Queued"),
  );
  assert.equal(await b.getByText(text, { exact: true }).count(), 1);
  await b
    .locator(".letter")
    .filter({ hasText: text })
    .locator("button")
    .first()
    .click();
  await a.waitForSelector(".their-reaction");
  await a.screenshot({ path: "checks/history-wide.png" });
  await b.screenshot({ path: "checks/history-small.png" });
  await b.reload();
  await openHistory(b);
  await b.waitForSelector(".reactions [aria-pressed=true]");
  // Hold the receiver between accepting mail and opening the IndexedDB
  // transaction. A clear requested now must be ordered after that write.
  await b.evaluate(() => {
    const encrypt = crypto.subtle.encrypt.bind(crypto.subtle);
    crypto.subtle.encrypt = async (...args) => {
      crypto.subtle.encrypt = encrypt;
      await new Promise((resolve) => {
        window.releaseHistory = resolve;
      });
      return encrypt(...args);
    };
  });
  const race = "Clear this incoming message";
  await a.fill("#history-draft", race);
  await a.press("#history-draft", "Enter");
  await b.waitForFunction(() => typeof window.releaseHistory === "function");
  b.once("dialog", (d) => d.accept());
  await b.click("#history-clear");
  await b.waitForTimeout(250);
  await b.evaluate(() => window.releaseHistory());
  await a.waitForFunction(
    (t) =>
      Array.from(document.querySelectorAll(".letter")).some(
        (r) => r.textContent.includes(t) && r.textContent.includes("Delivered"),
      ),
    race,
  );
  await b.waitForSelector("#history-list .history-empty", { timeout: 2000 });
  await b.reload();
  await openHistory(b);
  assert.equal(
    await b.locator("#history-list article").count(),
    0,
    "cleared message came back",
  );
  console.log(
    "PASS clear during incoming encryption stays cleared after reload",
  );
  await a.click("#close");
  await b.click("#close");
  console.log(
    "PASS encrypted rows, offline queue, reconnect, durable receipt, reaction, search",
  );
};
