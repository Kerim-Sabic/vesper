/* Render the project's own vector mark at native sizes for Windows Explorer. */
const { chromium } = require("playwright-core");
const fs = require("node:fs");
(async () => {
  const browser = await chromium.launch({
    headless: true,
    executablePath: process.env.BROWSER_EXE,
  });
  try {
    const page = await browser.newPage({
      viewport: { width: 256, height: 256 },
    });
    await page.setContent(
      "<style>*{margin:0}svg{width:82%;height:82%}div{display:grid;place-items:center;background:#15131e;border-radius:24%;}</style><div>" +
        fs.readFileSync("web/mark.svg", "utf8") +
        "</div>",
    );
    if (process.argv[2]) {
      for (const n of [44, 50, 150]) {
        await page.locator("div").evaluate((el, n) => {
          el.style.width = el.style.height = n + "px";
        }, n);
        await page.screenshot({
          path: require("node:path").join(process.argv[2], "Logo" + n + ".png"),
          omitBackground: true,
          clip: { x: 0, y: 0, width: n, height: n },
        });
      }
      return;
    }
    const sizes = [16, 24, 32, 48, 64, 128, 256],
      parts = [];
    const head = Buffer.alloc(6 + 16 * sizes.length);
    head.writeUInt16LE(1, 2);
    head.writeUInt16LE(sizes.length, 4);
    let pos = head.length;
    for (const [i, n] of sizes.entries()) {
      await page.locator("div").evaluate((el, n) => {
        el.style.width = el.style.height = n + "px";
      }, n);
      const png = await page.screenshot({
        omitBackground: true,
        clip: { x: 0, y: 0, width: n, height: n },
      });
      const p = 6 + 16 * i;
      head[p] = head[p + 1] = n % 256;
      head.writeUInt16LE(1, p + 4);
      head.writeUInt16LE(32, p + 6);
      head.writeUInt32LE(png.length, p + 8);
      head.writeUInt32LE(pos, p + 12);
      pos += png.length;
      parts.push(png);
    }
    fs.writeFileSync("design/vesper.ico", Buffer.concat([head, ...parts]));
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
