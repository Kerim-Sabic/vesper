import { createLens } from "./lens.js";
import { createFriends } from "./friends.js";
import { mark, icon } from "./icons.js";
import { MediaSession } from "./rtc.js";
import { createChat } from "./chat.js";

const $ = (id) => document.getElementById(id);
const body = document.body,
  modal = $("dialog");
// The native process follows the lifetime of its app windows, including reloads.
const windowLink = new WebSocket("ws://" + location.host + "/window");
window.addEventListener("pagehide", () => windowLink.close());
const labels = {
  lookout: "The Lookout",
  orbit: "In Orbit",
  sundown: "Sundown",
};
const prefs = {
  name: "",
  cover: "lookout",
  voice: "voice",
  mic: "",
  cam: "",
  speaker: "",
  resolution: "source",
  rate: "60",
  priority: "detail",
  theme: matchMedia("(prefers-color-scheme:light)").matches ? "light" : "dark",
  protect: true,
  shareSound: false,
  voiceVolume: 100,
  soundVolume: 75,
};
try {
  Object.assign(
    prefs,
    JSON.parse(localStorage.getItem("vesper.prefs") || "{}"),
  );
} catch {}
function save() {
  try {
    localStorage.setItem("vesper.prefs", JSON.stringify(prefs));
  } catch {}
}
function fresh() {
  return {
    name: "Friend",
    mic: false,
    camera: false,
    screen: false,
    sound: false,
  };
}
let remote = fresh(),
  socket = null,
  paired = false,
  hosting = false,
  pane = "",
  route = null,
  expires = 0,
  reported = null;
let toastTimer,
  localScreen = false,
  screenStart = 0,
  firstFrame = null,
  quietTimer;
let pace = 0,
  recovering = false;
const media = new MediaSession(prefs, {
  send,
  refresh: render,
  warn: notify,
  recover: () => {
    if (!recovering) send({ type: "recover" });
  },
});
const lens = createLens({ send, notify, media });
const friends = createFriends({
  send,
  show,
  notify,
  connect,
  disconnect,
  busy: () => !!socket,
  paired: () => paired,
  peerName: () => remote.name,
});
function mix(fromInput = false) {
  for (const id of ["voice", "sound"]) {
    const slider = $(id + "-volume");
    if (!fromInput) slider.value = prefs[id + "Volume"];
    $(id).volume = Number(slider.value) / 100;
    $(id + "-value").textContent = slider.value + "%";
    slider.oninput = () => mix(true);
  }
}
mix();
const chat = createChat({
  send,
  notify,
  paired: () => paired,
  who: (mine) => (mine ? prefs.name || "You" : remote.name),
  panel,
});
function label(el, text) {
  el.title = text;
  el.setAttribute("aria-label", text);
}
function notify(text) {
  if (modal.open) {
    $("error").textContent = text;
    $("error").hidden = false;
    return;
  }
  clearTimeout(toastTimer);
  $("toast").textContent = text;
  $("toast").hidden = false;
  toastTimer = setTimeout(() => ($("toast").hidden = true), 4700);
}
function panel(show) {
  body.classList.toggle("no-panel", !show);
  $("chat-toggle").setAttribute("aria-expanded", String(show));
  if (show) {
    $("chat-toggle").classList.remove("unread");
    $("timeline").scrollTop = $("timeline").scrollHeight;
  }
}
const narrow = matchMedia("(max-width:900px)");
panel(!narrow.matches);
narrow.onchange = (e) => panel(!e.matches);
$("chat-toggle").onclick = () => panel(body.classList.contains("no-panel"));
$("hide-panel").onclick = () => panel(false);
function theme() {
  document.documentElement.dataset.theme = prefs.theme;
  mark($("theme"), prefs.theme === "dark" ? "sun" : "moon");
  label($("theme"), prefs.theme === "dark" ? "Light theme" : "Dark theme");
}
$("theme").onclick = () => {
  prefs.theme = prefs.theme === "dark" ? "light" : "dark";
  theme();
  save();
};
theme();
function show(id, title) {
  pane = id;
  $("dialog-title").textContent = title;
  for (const el of modal.querySelectorAll('[id$="-pane"]'))
    el.hidden = el.id !== id + "-pane";
  $("error").hidden = true;
  if (!modal.open) modal.showModal();
}
$("close").onclick = () => modal.close();
modal.addEventListener("click", (e) => {
  if (e.target === modal) {
    const b = modal.getBoundingClientRect();
    if (
      e.clientX < b.left ||
      e.clientX > b.right ||
      e.clientY < b.top ||
      e.clientY > b.bottom
    )
      modal.close();
  }
});
modal.onclose = () => {
  if (modal.open) return;
  if (pane === "settings") mix();
  if (pane === "join" && !paired && socket) disconnect();
  pane = "";
  $("ticket").value = "";
};
$("scenes").onclick = () => {
  for (const btn of document.querySelectorAll("[data-choice]"))
    btn.setAttribute(
      "aria-pressed",
      String(btn.dataset.choice === prefs.cover),
    );
  show("scene", "Choose a backdrop");
};
for (const btn of document.querySelectorAll("[data-choice]")) {
  btn.onclick = () => {
    prefs.cover = btn.dataset.choice;
    save();
    render();
    modal.close();
  };
}

function send(data) {
  if (!paired || socket?.readyState !== WebSocket.OPEN) return false;
  socket.send(data instanceof Blob ? data : JSON.stringify(data));
  return true;
}
function profile() {
  send({ type: "profile", name: prefs.name || "Friend", cover: prefs.cover });
}
function disconnect(reason) {
  const old = socket;
  socket = null;
  old?.close();
  paired = false;
  recovering = false;
  pace = 0;
  friends.reset();
  lens.reset();
  hosting = false;
  remote = fresh();
  reported = route = null;
  localScreen = false;
  firstFrame = null;
  expires = 0;
  $("code").value = "";
  $("copy").disabled = true;
  $("connect").disabled = false;
  $("connect").lastChild.textContent = "Join room";
  document.title = "Vesper";
  media.close();
  chat.finish();
  chat.display();
  render();
  if (reason) notify(reason);
}
function eventFromPeer(event) {
  switch (event.type) {
    case "health":
      return media.feedback(event).catch(() => {});
    case "lens":
      return lens.event(event);
    case "card":
      return friends.card(event.address);
    case "profile":
      remote.name = friends.savedName() || event.name;
      remote.cover = event.cover;
      friends.refresh();
      break;
    case "state":
      if (event.screen !== remote.screen) {
        if (event.screen) {
          localScreen = false;
          screenStart = performance.now();
          firstFrame = null;
          media.lastRemoteFrame = null;
        } else {
          media.stats.in2 = null;
          firstFrame = null;
        }
      }
      Object.assign(remote, event);
      break;
    case "rtc":
      return media.signal(event);
    case "chat":
      return chat.message(event.text);
    case "seen":
      return chat.verified(event.id);
    case "report":
      reported = { ...event, at: performance.now() };
      return metrics();
  }
  render();
}
async function incoming(data) {
  if (typeof data !== "string") {
    if (new DataView(data).getUint16(0) === 65535) {
      lens.receive(data);
      return;
    }
    chat.receive(data);
    return;
  }
  const m = JSON.parse(data);
  switch (m.type) {
    case "recovering":
      recovering = true;
      paired = false;
      route = reported = firstFrame = null;
      remote = fresh();
      pace = 0;
      lens.reset();
      media.close();
      chat.finish();
      notify("Reconnecting… Devices are off.");
      render();
      break;
    case "invite":
      if (friends.invite(m.code, m.proof)) return;
      $("code").value = m.code;
      expires = Date.now() + m.seconds * 1000;
      $("copy").disabled = false;
      tickExpiry();
      render();
      break;
    case "paired":
      hosting = m.initiator;
      paired = true;
      recovering = false;
      friends.connected();
      expires = 0;
      $("code").value = "";
      $("ticket").value = "";
      if (modal.open && ["join", "host"].includes(pane)) modal.close();
      $("connect").disabled = false;
      $("connect").lastChild.textContent = "Join room";
      if (!m.resumed) chat.clear();
      profile();
      await media.open(hosting, m.port, m.alternate);
      render();
      if (document.hidden) document.title = "Friend joined · Vesper";
      notify(
        m.resumed
          ? "Reconnected. Turn your mic back on when ready."
          : "Connected. Turn on your mic to talk.",
      );
      break;
    case "route":
      route = m;
      try {
        await media.network(m.relay, m.ms);
      } catch {
        notify("Using automatic video quality.");
      }
      metrics();
      break;
    case "peer":
      await eventFromPeer(m.event);
      break;
    case "sent":
      chat.finish(m.file);
      break;
    case "fileError":
      chat.finish();
      break;
    case "ended":
      disconnect(m.reason);
      break;
  }
}
function connect(start) {
  if (socket) disconnect();
  // No previews are carried into a new call.
  media.close();
  const ws = (socket = new WebSocket("ws://" + location.host + "/socket"));
  ws.binaryType = "arraybuffer";
  ws.onopen = () => ws.send(JSON.stringify(start));
  let serial = Promise.resolve();
  ws.onmessage = (e) => {
    serial = serial
      .then(async () => {
        if (ws === socket) await incoming(e.data);
      })
      .catch((err) => {
        console.warn("Call setup failed", err.name);
        if (ws === socket)
          disconnect("Media setup failed. Please create a new invite.");
      });
  };
  ws.onclose = () => {
    if (ws === socket)
      disconnect("Connection ended. Make sure Vesper is still running.");
  };
  render();
}
function tickExpiry() {
  if (!expires) return;
  const s = Math.max(0, Math.ceil((expires - Date.now()) / 1000));
  $("expiry").textContent =
    "Waiting for your friend · " +
    Math.floor(s / 60) +
    ":" +
    String(s % 60).padStart(2, "0") +
    " left";
}
$("invite").onclick = () => {
  show("host", "Invite a friend");
  if (socket) return;
  $("code").value = "";
  $("copy").disabled = true;
  $("expiry").textContent = "Preparing a one-time invite…";
  connect({ type: "host" });
};
$("copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText($("code").value);
    mark($("copy"), "check");
    $("copy").lastChild.textContent = "Copied";
    setTimeout(() => {
      mark($("copy"), "copy");
      $("copy").lastChild.textContent = "Copy invite code";
    }, 1800);
  } catch {
    $("code").select();
    notify("Press Ctrl+C to copy your invite.");
  }
};
$("cancel-invite").onclick = () => {
  disconnect();
  modal.close();
};
$("join").onclick = () => {
  if (socket) disconnect();
  show("join", "Join with code");
  $("ticket").focus();
};
$("join-pane").onsubmit = (e) => {
  e.preventDefault();
  const code = $("ticket").value.trim();
  if (!/^V1-[a-zA-Z0-9_-]{66,508}$/.test(code))
    return notify("Paste the complete code starting with V1-.");
  $("error").hidden = true;
  $("connect").disabled = true;
  $("connect").lastChild.textContent = "Joining…";
  connect({ type: "join", code });
};
$("hangup").onclick = () => disconnect("You left the call.");
window.addEventListener("pagehide", () => {
  socket?.close();
  media.close();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) document.title = "Vesper";
});

function attach(el, track) {
  const last = el.srcObject?.getTracks()[0];
  if (track === last || (!track && !last)) return;
  el.srcObject = track ? new MediaStream([track]) : null;
  if (track)
    el.play().catch((e) => {
      if (e.name === "NotAllowedError" && el.tagName === "AUDIO")
        $("unblock").hidden = false;
    });
}
$("unblock").onclick = async () => {
  try {
    await Promise.all(
      ["voice", "sound"].map((k) =>
        $(k).srcObject ? $(k).play() : Promise.resolve(),
      ),
    );
    $("unblock").hidden = true;
  } catch {
    notify("Check audio permissions.");
  }
};
function setVoice(id, on) {
  $(id).replaceChildren(
    icon(on ? "mic" : "mute"),
    document.createTextNode(on ? "Mic on" : "Muted"),
  );
}
function render() {
  const s = media.state,
    tracks = media.tracks,
    rx = media.receivers;
  body.classList.toggle("paired", paired);
  const cover = (paired && !hosting && remote.cover) || prefs.cover;
  $("stage").dataset.cover = cover;
  $("room-title").textContent = labels[cover];
  if (
    paired &&
    pace !== media.level &&
    send({ type: "pace", level: media.level })
  )
    pace = media.level;
  $("lobby").hidden = paired || recovering || s.screen;
  $("recovering").hidden = !recovering;
  $("friends").disabled = recovering;
  for (const id of ["mic", "cam", "share"])
    if (recovering || $(id).dataset.recovering) {
      $(id).disabled = recovering;
      $(id).dataset.recovering = recovering ? "yes" : "";
    }
  $("pair").hidden =
    !paired || s.screen || remote.screen || s.camera || remote.camera;
  $("talk").hidden = s.mic;
  $("invite").lastChild.textContent =
    socket && !paired ? "View invite" : "Invite a friend";
  $("me").textContent = $("self-label").textContent = prefs.name || "You";
  $("self-status").textContent = s.mic
    ? paired
      ? "Mic on"
      : "Mic preview"
    : "Mic off";
  $("friend-label").textContent = $("camera-name").textContent = remote.name;
  setVoice("self-mic", s.mic);
  setVoice("friend-mic", remote.mic);
  for (const el of document.querySelectorAll(
    ".avatar.self:not(.entry .avatar)",
  ))
    el.textContent = Array.from(prefs.name || "You")[0].toUpperCase();
  $("friend-card").querySelector(".avatar").textContent = Array.from(
    remote.name,
  )[0].toUpperCase();
  mark($("cam"), s.camera ? "camera" : "nocam");
  mark($("mic"), s.mic ? "mic" : "mute");
  label($("cam"), s.camera ? "Turn off camera" : "Turn on camera");
  label($("mic"), s.mic ? "Mute microphone" : "Turn on microphone");
  $("mic").setAttribute("aria-pressed", String(s.mic));
  $("cam").setAttribute("aria-pressed", String(s.camera));
  $("share").setAttribute("aria-pressed", String(s.screen));
  const shareLabel = s.screen ? "Stop sharing" : "Share screen";
  $("share").querySelector("span").textContent = shareLabel;
  label($("share"), shareLabel);
  label($("hangup"), paired || recovering ? "Leave call" : "Stop preview");
  $("hangup").hidden = !(paired || recovering || s.mic || s.camera || s.screen);
  $("status").hidden = !paired;
  $("preset-name").textContent =
    { source: "Source", "4k": "4K" }[prefs.resolution] ||
    prefs.resolution + "p";
  $("preset-name").textContent += " · " + prefs.rate + " fps";
  if (media.limited)
    $("preset-name").textContent = [
      "",
      "Camera reduced",
      "Screen reduced",
      "Low bandwidth",
    ][media.level];
  attach($("voice"), remote.mic ? rx[0] : null);
  attach($("sound"), remote.sound ? rx[3] : null);
  if (!paired) $("unblock").hidden = true;
  attach($("local-cam"), tracks[1]);
  attach($("remote-cam"), remote.camera ? rx[1] : null);
  $("local-tile").hidden = !s.camera;
  $("remote-tile").hidden = !remote.camera;
  const sharing = s.screen || remote.screen;
  $("media").hidden = !sharing && !s.camera && !remote.camera;
  $("media").classList.toggle("sharing", sharing);
  $("media").classList.toggle("preview", !paired && !sharing);
  $("viewer").hidden = !sharing;
  if (!sharing && document.fullscreenElement === $("viewer"))
    document.exitFullscreen().catch(() => {});
  $("switch-screen").hidden = !(s.screen && remote.screen);
  if (!s.screen) localScreen = false;
  if (!remote.screen) localScreen = true;
  const displayTrack = sharing ? (localScreen ? tracks[2] : rx[2]) : null;
  if ($("screen-video").srcObject?.getTracks()[0] !== displayTrack) resetZoom();
  attach($("screen-video"), displayTrack);
  $("screen-label").textContent =
    (localScreen
      ? paired
        ? "Your screen"
        : "Local preview"
      : remote.name + "’s screen") +
    ((localScreen ? s.sound : remote.sound) ? " + audio" : "");
  lens.render({ paired, remoteScreen: !!remote.screen, localScreen });
  $("frame").hidden = !paired || !s.screen || !localScreen;
  metrics();
}
function resetZoom() {
  $("viewport").classList.remove("pixels");
  $("zoom").textContent = "1:1";
}
$("switch-screen").onclick = () => {
  localScreen = !localScreen;
  render();
};
$("zoom").onclick = () => {
  const active = $("viewport").classList.toggle("pixels");
  $("zoom").textContent = active ? "Fit" : "1:1";
};
let drag;
$("viewport").onpointerdown = (e) => {
  if (!$("viewport").classList.contains("pixels")) return;
  drag = [e.clientX, e.clientY];
  $("viewport").setPointerCapture(e.pointerId);
};
$("viewport").onpointermove = (e) => {
  if (!drag) return;
  $("viewport").scrollBy(drag[0] - e.clientX, drag[1] - e.clientY);
  drag = [e.clientX, e.clientY];
};
$("viewport").onlostpointercapture = () => {
  drag = null;
};
$("viewer").onpointermove = () => {
  $("viewer").classList.remove("quiet");
  clearTimeout(quietTimer);
  quietTimer = setTimeout(() => $("viewer").classList.add("quiet"), 2800);
};
$("fullscreen").onclick = async () => {
  try {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await $("viewer").requestFullscreen();
  } catch {
    notify("Fullscreen is unavailable in this window.");
  }
};
$("screen-video").ondblclick = () => $("fullscreen").click();
$("frame").onclick = () => {
  const video = $("screen-video");
  if (!localScreen || !media.state.screen || !video.videoWidth)
    return notify("Waiting for the first captured frame.");
  const canvas = document.createElement("canvas"),
    original = socket;
  canvas.width = video.videoWidth;
  canvas.height = video.videoHeight;
  canvas.getContext("2d").drawImage(video, 0, 0);
  canvas.toBlob((blob) => {
    if (original !== socket || !paired) return;
    if (!blob) return notify("Frame capture failed.");
    chat.upload(
      new File(
        [blob],
        "Vesper-" +
          canvas.width +
          "x" +
          canvas.height +
          "-" +
          Date.now() +
          ".png",
        { type: "image/png" },
      ),
    );
  }, "image/png");
};
async function toggle(i) {
  const button = $(["mic", "cam", "share"][i]);
  button.disabled = true;
  if (i === 2) reported = null;
  try {
    if (!paired && socket)
      return notify("Wait for your friend to connect before enabling media.");
    await media.toggle(i);
    if (!paired && media.tracks[i])
      notify(
        "Local preview only. Devices turn off when you start a new session.",
      );
  } catch (e) {
    const device = ["microphone", "camera", "screen"][i];
    notify(
      e.name === "NotAllowedError"
        ? "No " + device + " shared. Check permissions or try again."
        : e.name === "NotFoundError"
          ? "No " + device + " found."
          : "Could not start the " + device + ". Check your device settings.",
    );
  } finally {
    button.disabled = false;
    render();
  }
}
$("talk").onclick = () => $("mic").click();
$("mic").onclick = () => toggle(0);
$("cam").onclick = () => toggle(1);
$("share").onclick = () => toggle(2);

function describe(d) {
  if (!d?.width) return "Waiting for video";
  return (
    d.width +
    " × " +
    d.height +
    (d.fps != null ? " · " + Math.round(d.fps) + " fps" : "") +
    (d.mbps != null ? " · " + d.mbps.toFixed(1) + " Mbps" : "")
  );
}
function metrics() {
  const stats = media.stats,
    src = media.tracks[2]?.getSettings();
  const remoteFrame =
    remote.screen &&
    media.lastRemoteFrame &&
    performance.now() - media.lastRemoteFrame < 5000
      ? stats.in2
      : null;
  const delivered =
    reported && performance.now() - reported.at < 5500 ? reported : null;
  if (remoteFrame && !firstFrame) {
    firstFrame = Math.round(performance.now() - screenStart);
    performance.mark("vesper-first-screen-frame", {
      detail: { ms: firstFrame },
    });
  }
  $("frame-stats").textContent = localScreen
    ? paired
      ? "Received · " + describe(delivered)
      : src
        ? src.width + " × " + src.height
        : ""
    : describe(remoteFrame);
  $("status").querySelector("span").textContent =
    media.pc?.connectionState === "failed"
      ? "Media unavailable"
      : media.pc?.connectionState !== "connected"
        ? "Connecting media…"
        : route
          ? (route.relay ? "Relay" : "Direct") + " · " + route.ms + " ms"
          : "Connected";
  $("self-card").classList.toggle(
    "speaking",
    !!media.state.mic && stats.out0?.level > 0.015,
  );
  $("friend-card").classList.toggle(
    "speaking",
    remote.mic && stats.in0?.level > 0.015,
  );
  if (!modal.open || pane !== "stats") return;
  const rows = [];
  if (route)
    rows.push([
      "Connection",
      (route.relay ? "Relay" : "Direct") + " · " + route.ms + " ms RTT",
    ]);
  if (media.limited)
    rows.push(["Voice protection", media.limitLabel.split(" · ").pop()]);
  const voice = stats.in0;
  if (voice && remote.mic) {
    rows.push([
      "Voice received",
      voice.codec.toUpperCase() +
        " · " +
        (voice.kbps == null ? "…" : Math.round(voice.kbps) + " kbps"),
    ]);
    rows.push(["Audio jitter", Math.round((voice.jitter || 0) * 1000) + " ms"]);
  }
  const mic = media.tracks[0]?.getSettings();
  if (mic)
    rows.push([
      "Microphone",
      [
        mic.sampleRate ? mic.sampleRate / 1000 + " kHz" : "",
        mic.channelCount ? mic.channelCount + " ch" : "",
      ]
        .filter(Boolean)
        .join(" · ") || "Active",
    ]);
  if (src)
    rows.push(
      ["Captured", src.width + " × " + src.height],
      ["Friend receives", describe(delivered)],
    );
  if (remote.screen)
    rows.push(
      ["You receive", describe(remoteFrame)],
      ["Screen codec", remoteFrame?.codec || "Waiting"],
    );
  $("stats").replaceChildren();
  for (const [title, value] of rows) {
    const line = document.createElement("div"),
      term = document.createElement("dt"),
      def = document.createElement("dd");
    term.textContent = title;
    def.textContent = value;
    line.append(term, def);
    $("stats").append(line);
  }
}
$("status").onclick = $("frame-stats").onclick = () => {
  show("stats", "Connection details");
  metrics();
};
setInterval(() => {
  tickExpiry();
  media
    .sample(remote.screen)
    .then(metrics)
    .catch(() => {});
}, 1000);

$("preset").onclick = $("quality").onclick = () => {
  for (const key of ["resolution", "rate", "priority"])
    $(key).value = prefs[key];
  $("protect").checked = prefs.protect;
  $("share-sound").checked = prefs.shareSound;
  show("quality", "Screen quality");
};
$("quality-pane").onsubmit = async (e) => {
  e.preventDefault();
  for (const key of ["resolution", "rate", "priority"])
    prefs[key] = $(key).value;
  prefs.protect = $("protect").checked;
  prefs.shareSound = $("share-sound").checked;
  save();
  render();
  try {
    await media.retune();
    if (media.state.camera) await media.sync(1);
    if (media.state.sound) await media.sync(3);
    modal.close();
  } catch {
    notify(
      "Saved for the next share. This capture could not change quality midstream.",
    );
  }
};
async function setSpeakers() {
  if (typeof $("voice").setSinkId === "function") {
    await Promise.all(
      ["voice", "sound"].map((id) => $(id).setSinkId(prefs.speaker)),
    );
  }
}
$("profile").onclick =
  $("settings").onclick =
  $("voice-settings").onclick =
    async () => {
      $("name").value = prefs.name;
      $("voice-mode").value = prefs.voice;
      $("speaker-row").hidden = typeof $("voice").setSinkId !== "function";
      show("settings", "Audio, video & profile");
      const devices =
        (await navigator.mediaDevices?.enumerateDevices().catch(() => [])) ||
        [];
      for (const [key, kind] of [
        ["mic", "audioinput"],
        ["cam", "videoinput"],
        ["speaker", "audiooutput"],
      ]) {
        const select = $(key + "-device");
        select.replaceChildren(new Option("System default", ""));
        devices
          .filter(
            (d) =>
              d.kind === kind &&
              d.deviceId &&
              d.label &&
              d.deviceId !== "default",
          )
          .forEach((d) => select.add(new Option(d.label, d.deviceId)));
        select.value = prefs[key];
        if (select.selectedIndex < 0) select.selectedIndex = 0;
      }
    };
$("settings-pane").onsubmit = async (e) => {
  e.preventDefault();
  const before = { ...prefs };
  for (const id of ["voice", "sound"])
    prefs[id + "Volume"] = Number($(id + "-volume").value);
  prefs.name = $("name").value.trim();
  prefs.voice = $("voice-mode").value;
  for (const k of ["mic", "cam", "speaker"]) prefs[k] = $(k + "-device").value;
  save();
  profile();
  render();
  modal.close();
  try {
    if (before.speaker !== prefs.speaker) await setSpeakers();
    if (
      media.state.mic &&
      (before.voice !== prefs.voice || before.mic !== prefs.mic)
    )
      await media.toggle(0, true);
    if (media.state.camera && before.cam !== prefs.cam)
      await media.toggle(1, true);
  } catch {
    notify(
      "Could not switch devices. Check permissions and select an available device.",
    );
  }
};
if (prefs.speaker)
  setSpeakers().catch(() =>
    notify("Saved speakers unavailable. Using system output."),
  );
render();
