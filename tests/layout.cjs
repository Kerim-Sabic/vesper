const { chromium } = require("playwright-core");
const assert = require("node:assert/strict");
(async () => {
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.BROWSER_EXE,
  });
  try {
    for (const [width, height, theme] of [
      [1440, 900, "dark"],
      [1280, 720, "light"],
      [390, 844, "dark"],
      [375, 700, "light"],
      [320, 580, "dark"],
    ]) {
      const p = await browser.newPage({
        viewport: { width, height },
        colorScheme: theme,
      });
      const errors = [];
      p.on("pageerror", (error) => errors.push(error.message));
      await p.goto(process.argv[2]);
      await p.waitForSelector("#invite svg");
      const shot = async (name) =>
        p.screenshot({ path: "checks/" + name + "-" + width + ".png" });
      await p.waitForTimeout(300);
      await shot("home");
      const issues = await p.evaluate(() =>
        [...document.querySelectorAll("button,aside,.welcome,.deck")]
          .filter((e) => {
            if (!e.clientHeight) return false;
            const r = e.getBoundingClientRect();
            return (
              r.x < 0 || r.right > innerWidth + 1 || r.bottom > innerHeight + 1
            );
          })
          .map((e) => e.id || e.className),
      );
      console.log(theme, width, issues);
      assert.deepEqual(issues, []);
      await p.click("#quality");
      await p.selectOption("#resolution", "4k");
      await p.click("#quality-pane button");
      await p.click("#scenes");
      await p.click("[data-choice=orbit]");
      assert.equal(await p.innerText("h1"), "In Orbit");
      await p.click("#theme");
      await p.click("#join");
      await p.fill("#ticket", "invalid");
      await p.click("#connect");
      assert.match(await p.textContent("#error"), /complete/);
      await p.click("#close");
      if (width < 900) await p.click("#chat-toggle");
      await p.click("#files-tab");
      assert.equal(await p.textContent("#empty-title"), "Shared files");
      await p.click("#hide-panel");
      await p.click("#settings");
      await shot("prefs");
      await p.locator("#lab-test").scrollIntoViewIfNeeded();
      await shot("mic-controls");
      const clipped = await p.evaluate(() =>
        [...document.querySelectorAll("#mic-lab button")]
          .filter((e) => e.offsetWidth && e.scrollWidth > e.clientWidth + 1)
          .map((e) => e.id),
      );
      assert.deepEqual(clipped, []);
      await p.click("#close");
      assert.deepEqual(errors, []);
      await p.close();
    }
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
