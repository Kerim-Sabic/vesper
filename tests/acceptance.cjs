/* Run the actual unpacked binary, one scenario at a time. */
const { spawn, spawnSync } = require("node:child_process");
const { once } = require("node:events");
const path = require("node:path");
const fs = require("node:fs");
const exe = path.resolve(process.argv[2]);
const online = process.argv.includes("--internet");
const output = path.resolve("checks");
fs.mkdirSync(output, { recursive: true });
const env = { ...process.env };
if (!env.BROWSER_EXE && process.platform === "win32") {
  const edge = path.join(
    process.env["ProgramFiles(x86)"] || "C:/Program Files (x86)",
    "Microsoft/Edge/Application/msedge.exe",
  );
  if (fs.existsSync(edge)) env.BROWSER_EXE = edge;
}
let failed = 0;
function run(cmd, args, name) {
  console.log("Starting", name);
  const result = spawnSync(cmd, args, {
    timeout: 155000,
    windowsHide: true,
    env,
    encoding: "utf8",
  });
  const log = [result.stdout, result.stderr, result.error?.message]
    .filter(Boolean)
    .join("\n");
  fs.writeFileSync(path.join(output, "accept-" + name + ".log"), log);
  if (result.status !== 0) {
    failed++;
    console.error(name, log.slice(-1200));
  } else console.log("PASS", name);
}
(async () => {
  const launcher = spawn(exe, ["--serve"], {
    windowsHide: true,
    env: { ...env, VESPER_PORT: "39210", VESPER_TEST_MODE: "loopback" },
  });
  try {
    await once(launcher.stdout, "data");
    run(
      process.execPath,
      ["tests/layout.cjs", "http://127.0.0.1:39210/"],
      "layouts",
    );
  } finally {
    launcher.kill();
  }
  run(process.execPath, ["tests/adaptive.cjs"], "adaptive");
  run(
    process.execPath,
    ["tests/friends.cjs", exe, "loopback", "--upgrade"],
    "friends",
  );
  run("python", ["tests/routing.py", exe, "loopback"], "invites");
  run("python", ["tests/recovery.py", exe], "hangup");
  run(process.execPath, ["tests/tab.cjs", exe], "native-tab");
  run(process.execPath, ["tests/call.cjs", exe, "loopback", "canvas5k"], "5k");
  if (online) {
    run(
      process.execPath,
      ["tests/friends.cjs", exe, "online"],
      "friends-online",
    );
    run(
      process.execPath,
      ["tests/call.cjs", exe, "online", "canvas60"],
      "direct",
    );
    run(process.execPath, ["tests/call.cjs", exe, "relay", "canvas"], "relay");
  }
  console.log(
    failed ? "Failures: " + failed : "All requested scenarios passed",
  );
  if (failed) process.exitCode = 1;
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
