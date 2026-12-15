const { chromium } = require("playwright-core");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const assert = require("node:assert/strict");
const { resolve } = require("node:path");
const child = spawn(resolve(process.argv[2]), ["--serve"], {
  windowsHide: true,
  env: { ...process.env, VESPER_PORT: "39539", VESPER_TEST_MODE: "loopback" },
});
(async () => {
  let browser;
  try {
    await once(child.stdout, "data");
    browser = await chromium.launch({
      headless: true,
      executablePath:
        process.env.BROWSER_EXE ||
        "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
    });
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto("http://127.0.0.1:39539/");
    await page.evaluate(() =>
      localStorage.setItem(
        "vesper.contacts.2",
        JSON.stringify({
          key: "invalid-test-key",
          contacts: [{ name: "Test", address: "a".repeat(64) + "@39538" }],
        }),
      ),
    );
    await page.reload();
    await page.click("#friends");
    await page.waitForSelector("#reset-key");
    page.once("dialog", (d) => d.dismiss());
    await page.click("#reset-key");
    assert.equal(await page.locator(".contact").count(), 1);
    page.once("dialog", (d) => d.accept());
    await page.click("#reset-key");
    await page.waitForFunction(
      () =>
        JSON.parse(localStorage.getItem("vesper.contacts.2")).key.length > 100,
    );
    assert.equal(await page.locator(".contact").count(), 0);
    await page.click("#close");
    await page.click("#invite");
    await page.waitForFunction(() =>
      document.querySelector("#code").value.startsWith("V1-"),
    );
    assert.deepEqual(errors, []);
    console.log(
      "PASS fresh browser profile with a broken test key, cancelled reset, confirmed reset, fresh key and working invite",
    );
  } finally {
    await browser?.close();
    child.kill();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
