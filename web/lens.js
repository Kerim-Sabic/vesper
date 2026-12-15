// Sharp detail ("lens"): while one friend shares a screen, the other can pick a
// spot on the live video and get a lossless PNG crop of exactly that spot,
// taken from the presenter's own capture (not from the compressed stream).
//
// Guarantees:
//  * Only the track that is being shared right now (media.tracks[2]) is ever read.
//  * The presenter opts in for each share. The grant ends when the share changes
//    (new track, another surface, stopped, call reset) or after GRANT_MS.
//  * Requests are validated and rate limited on both sides. A reply is shown only
//    if it answers the one request that is still pending for the current grant.
//
// Peer messages: {type:"lens", kind, id, x, y}, all five fields always present.
//   viewer -> presenter  sync     id "-"                ask the current grant state
//                        request  id grant id or "-"    ask the presenter to allow
//                        ask      id grant(16) + nonce(16) hex, x/y in the frame
//   presenter -> viewer  allow    id grant id (16 hex)
//                        deny     id grant id (16 hex)  off, expired, or new share
//                        busy     id ask id             too many requests
//                        miss     id ask id             could not capture
// Reply bytes (send(blob)): [255,255] + 32 ASCII hex ask id + PNG (<= 2 MiB).
import { icon } from "./icons.js";

const $ = (id) => document.getElementById(id);
const GRANT_MS = 15 * 60e3; // how long one opt-in lasts
const VIEW_MS = 2 * 60e3; // how long a crop stays on screen
const PENDING_MS = 8e3; // how long the viewer waits for a reply
const NOTE_MS = 4200;
const ASK_GAP = 700; // viewer: minimum time between asks
const SERVE_GAP = 450; // presenter: minimum time between crops
const SERVE_MAX = 12; // presenter: crops per SERVE_WINDOW
const SERVE_WINDOW = 10e3;
const FLOOD_MAX = 40; // presenter: asks per window before it stops replying
const MAX_PNG = 2 * 1024 * 1024; // accepted: the PNG part of a reply
const PREFIX = 34;
const SEND_PNG = MAX_PNG - PREFIX; // sent: whole reply stays within 2 MiB
const HEX16 = /^[0-9a-f]{16}$/;
const HEX32 = /^[0-9a-f]{32}$/;
const PNG_SIGNATURE = [137, 80, 78, 71, 13, 10, 26, 10];

const ascii = (v) => typeof v === "string" && /^[\x20-\x7e]{1,64}$/.test(v);
const unit = (v) =>
  typeof v === "number" && Number.isFinite(v) && v >= 0 && v <= 1;
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const hex = (n) =>
  Array.from(crypto.getRandomValues(new Uint8Array(n / 2)), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
const alive = (t) => t?.readyState === "live";

function tag(type, cls, text) {
  const el = document.createElement(type);
  if (cls) el.className = cls;
  if (text != null) el.textContent = text;
  return el;
}
function button(cls, label, name, text) {
  const b = tag("button", cls);
  b.type = "button";
  if (label) {
    b.title = label;
    b.setAttribute("aria-label", label);
  }
  if (name) b.append(icon(name));
  if (text) b.append(tag("span", null, text));
  return b;
}
function set(el, prop, value) {
  if (el[prop] !== value) el[prop] = value;
}

// Where a click landed in the remote frame, 0..1 on both axes, or null when it
// hit the letterbox bars. Works for "fit" (object-fit: contain) and for 1:1
// mode (element = frame size, possibly scrolled) because it measures the
// element box that is on screen right now.
export function locate(video, clientX, clientY) {
  const w = video.videoWidth,
    h = video.videoHeight;
  if (!w || !h) return null;
  const r = video.getBoundingClientRect();
  if (!(r.width > 0 && r.height > 0)) return null;
  const scale = Math.min(r.width / w, r.height / h);
  const cw = w * scale,
    ch = h * scale;
  const x = (clientX - (r.left + (r.width - cw) / 2)) / cw,
    y = (clientY - (r.top + (r.height - ch) / 2)) / ch;
  return x < 0 || x > 1 || y < 0 || y > 1 ? null : { x, y };
}

// Crop window in source pixels: a fixed-size window centred on the spot and
// kept inside the frame, so every pixel is copied 1:1 (no scaling).
export function cropWindow(W, H, nx, ny, scale = 1) {
  const cw = Math.min(W, Math.round(clamp(W * 0.25, 480, 960) * scale));
  const ch = Math.min(H, Math.round(cw * 0.625));
  return {
    sx: clamp(Math.round(nx * W - cw / 2), 0, W - cw),
    sy: clamp(Math.round(ny * H - ch / 2), 0, H - ch),
    cw,
    ch,
  };
}

function pngSize(bytes) {
  if (bytes.length < 33 || PNG_SIGNATURE.some((b, i) => bytes[i] !== b))
    return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452)
    return null;
  const w = view.getUint32(16),
    h = view.getUint32(20);
  return w >= 1 && h >= 1 && w <= 8192 && h <= 8192 && w * h <= 25e6
    ? { w, h }
    : null;
}

const within = (promise, ms) =>
  Promise.race([
    promise,
    new Promise((_, no) => setTimeout(() => no(Error("timeout")), ms)),
  ]);

// `timing` only exists so tests can change the lifetimes and the pick spacing.
export function createLens({ send, notify, media, timing }) {
  const T = {
    grant: GRANT_MS,
    view: VIEW_MS,
    pending: PENDING_MS,
    gap: ASK_GAP,
    ...timing,
  };
  const ctx = { paired: false, remoteScreen: false, localScreen: false };
  const ui = {};
  let built = false,
    epoch = 0,
    noteTimer = 0,
    wasRemote = false,
    wasPaired = false;
  // Viewer side.
  let grant = null, // {id, on, until}
    armed = false,
    wantArm = 0, // when the viewer asked for permission, if they did
    pending = null, // {id, at, epoch}
    view = null, // {url, until}
    lastAsk = -Infinity,
    lastRequest = -Infinity,
    pickAt = -Infinity,
    down = null;
  // Presenter side.
  let share = null, // {track, sig, id, on, until, views, want, wantAt, cap, video}
    working = false,
    lastServe = -Infinity;
  const served = [],
    flood = [];

  const friend = () => $("friend-label")?.textContent.trim() || "Your friend";
  const speak = (kind, id, x = 0, y = 0) =>
    send({ type: "lens", kind, id, x, y });

  // ------------------------------------------------------------- interface
  function build() {
    if (built) return true;
    const viewer = $("viewer"),
      tools = $("view-tools"),
      info = $("screen-info");
    if (!viewer || !tools || !info) return false;
    built = true;
    ui.viewer = viewer;
    ui.btn = button("lens-btn", "", "add", "Detail");
    tools.insertBefore(ui.btn, $("zoom"));
    ui.chip = button("lens-chip", "", "scene", "Allow detail");
    info.append(ui.chip);
    ui.note = tag("div", "lens-note");
    ui.note.setAttribute("role", "status");
    ui.note.hidden = true;
    ui.card = tag("div", "lens-card");
    ui.card.setAttribute("role", "dialog");
    ui.card.setAttribute("aria-label", "Sharp detail");
    ui.card.hidden = true;
    const head = tag("div", "lens-head"),
      title = tag("div", "lens-title");
    ui.meta = tag("small", "lens-meta");
    title.append(icon("scene"), tag("b", null, "Sharp detail"), ui.meta);
    ui.again = button("lens-again", "Pick another spot", "", "Another spot");
    ui.close = button("lens-close", "Close sharp detail", "close");
    head.append(title, ui.again, ui.close);
    ui.img = tag("img");
    ui.img.alt = "Lossless crop of the shared screen";
    ui.img.decoding = "async";
    ui.img.draggable = false;
    ui.card.append(head, tag("div", "lens-body"));
    ui.card.lastChild.append(ui.img);
    viewer.append(ui.note, ui.card);

    ui.btn.onclick = onButton;
    ui.chip.onclick = () => {
      if (share && ctx.paired) allow(!share.on);
    };
    ui.close.onclick = () => closeView();
    ui.again.onclick = () => {
      closeView();
      arm(true);
    };
    ui.img.onload = fit;
    new ResizeObserver(() => {
      ui.viewer.style.setProperty("--lens-w", ui.viewer.clientWidth + "px");
      ui.viewer.style.setProperty("--lens-h", ui.viewer.clientHeight + "px");
      fit();
    }).observe(viewer);

    const port = $("viewport");
    port.addEventListener(
      "pointerdown",
      (e) => {
        down =
          armed && e.isPrimary && e.button === 0
            ? [e.clientX, e.clientY]
            : null;
      },
      true,
    );
    port.addEventListener(
      "pointerup",
      (e) => {
        const start = down;
        down = null;
        if (
          !armed ||
          !start ||
          Math.hypot(e.clientX - start[0], e.clientY - start[1]) > 8
        )
          return;
        pick(e.clientX, e.clientY);
      },
      true,
    );
    // A picking click must not also toggle fullscreen through a double click.
    port.addEventListener(
      "dblclick",
      (e) => {
        if (armed || performance.now() - pickAt < 600) e.stopPropagation();
      },
      true,
    );
    document.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (armed) arm(false);
      else if (view) closeView();
      else return;
      e.preventDefault();
    });
    return true;
  }

  // Show pixels crisply: when the picture is shown at a whole multiple of its
  // size on the physical screen, keep hard pixel edges instead of smoothing.
  function fit() {
    if (!ui.img?.naturalWidth || ui.card.hidden) return;
    const scale =
      (ui.img.getBoundingClientRect().width * devicePixelRatio) /
      ui.img.naturalWidth;
    ui.img.style.imageRendering =
      scale >= 1 && Math.abs(scale - Math.round(scale)) < 0.02
        ? "pixelated"
        : "auto";
  }

  function note(text, sticky = false) {
    if (!built) return;
    clearTimeout(noteTimer);
    set(ui.note, "textContent", text);
    ui.note.hidden = false;
    if (!sticky) noteTimer = setTimeout(hint, NOTE_MS);
  }
  function hint() {
    if (armed) note("Click the spot you want to see sharp. Esc cancels.", true);
    else if (pending) note("Getting the sharp detail…", true);
    else ui.note.hidden = true;
  }

  const viewable = () => ctx.paired && ctx.remoteScreen && !ctx.localScreen;

  function arm(on) {
    armed = !!on && viewable() && !!grant?.on && !pending;
    ui.viewer?.classList.toggle("lens-armed", armed);
    if (armed) hint();
    else if (built && !pending) ui.note.hidden = true;
    paint();
  }

  function paint() {
    if (!built) return;
    const show = viewable();
    set(ui.btn, "hidden", !show);
    ui.btn.setAttribute("aria-pressed", String(armed));
    set(ui.btn, "disabled", !!pending);
    ui.btn.classList.toggle("lens-wait", !grant?.on);
    set(
      ui.btn,
      "title",
      grant?.on
        ? "Pick a spot on the screen to see it in full detail"
        : "Ask " + friend() + " to allow sharp detail",
    );
    ui.btn.setAttribute("aria-label", ui.btn.title);
    const mine = !!share && ctx.paired;
    set(ui.chip, "hidden", !mine);
    if (mine) {
      const left = Math.max(1, Math.ceil((share.until - Date.now()) / 60e3));
      const text = share.on
        ? (ctx.localScreen ? "Detail on" : "Your detail on") +
          " · " +
          left +
          " min"
        : ctx.localScreen
          ? "Allow detail"
          : "Allow detail on your screen";
      set(ui.chip.lastChild, "textContent", text);
      ui.chip.setAttribute("aria-pressed", String(share.on));
      ui.chip.classList.toggle("want", share.want && !share.on);
      const hover = share.on
        ? friend() +
          " can request sharp, lossless crops of this share. It ends when you stop or change the share. Click to turn off."
        : "Let " +
          friend() +
          " request sharp, lossless crops of this share for " +
          Math.round(T.grant / 60e3) +
          " minutes. Click to allow.";
      set(ui.chip, "title", hover);
      ui.chip.setAttribute("aria-label", hover);
    }
    ui.viewer.classList.toggle("lens-attn", !!share?.want && !share.on);
  }

  // ----------------------------------------------------------------- viewer
  function onButton() {
    if (!viewable() || pending) return;
    if (grant?.on) return arm(!armed);
    // Not allowed yet: ask the presenter, and arm as soon as they agree.
    wantArm = performance.now();
    const now = performance.now();
    if (now - lastRequest < 6000)
      return note("Waiting for " + friend() + " to allow sharp detail…");
    lastRequest = now;
    if (!speak("request", grant?.id || "-"))
      return note("The call is not connected.");
    note(
      "Asked " +
        friend() +
        " to allow sharp detail. It turns on when they agree.",
    );
  }

  function pick(cx, cy) {
    if (!viewable() || !grant?.on || pending) return;
    pickAt = performance.now();
    const spot = locate($("screen-video"), cx, cy);
    if (!spot) return note("Click inside the screen, not the empty edge.");
    if (pickAt - lastAsk < T.gap) return note("One moment, then try again.");
    lastAsk = pickAt;
    const id = grant.id + hex(16);
    const at = (v) => Math.round(clamp(v, 0, 1) * 1e5) / 1e5;
    if (!speak("ask", id, at(spot.x), at(spot.y)))
      return note("The call is not connected.");
    pending = { id, at: Date.now(), epoch };
    closeView();
    arm(false);
    note("Getting the sharp detail…", true);
    paint();
  }

  // Drop everything tied to the current grant, e.g. the picture, a pending
  // request and the pick mode.
  function dropView(text) {
    pending = null;
    wantArm = 0;
    closeView();
    arm(false);
    if (text) note(text);
  }
  function closeView() {
    if (view) URL.revokeObjectURL(view.url);
    view = null;
    if (!built) return;
    if (!ui.card.hidden) {
      ui.card.hidden = true;
      ui.img.removeAttribute("src");
    }
    if (!pending && !armed) ui.note.hidden = true;
  }

  function peerAllow(e) {
    if (!HEX16.test(e.id) || !ctx.paired || !ctx.remoteScreen) return;
    const changed = grant && grant.id !== e.id;
    const fresh = !grant?.on;
    if (changed) dropView();
    grant = { id: e.id, on: true, until: Date.now() + T.grant };
    if (wantArm && performance.now() - wantArm < 120e3) {
      wantArm = 0;
      arm(true);
    } else if (fresh) note(friend() + " turned on sharp detail.");
    paint();
  }
  function peerDeny(e) {
    if (!HEX16.test(e.id) || !ctx.paired || !ctx.remoteScreen) return;
    const was = grant?.on;
    // A pending "please allow" survives the sync reply for the same share.
    const wants = wantArm && (!grant || grant.id === e.id);
    dropView();
    wantArm = wants;
    grant = { id: e.id, on: false, until: 0 };
    if (was) note(friend() + " turned off sharp detail.");
    paint();
  }
  function peerReply(e, text) {
    if (!pending || pending.id !== e.id) return;
    pending = null;
    note(text);
    paint();
  }

  // The bytes of one crop: validate everything before it can reach the screen.
  function receive(buffer) {
    const bytes =
      buffer instanceof ArrayBuffer
        ? new Uint8Array(buffer)
        : ArrayBuffer.isView(buffer)
          ? new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength)
          : null;
    if (!bytes || bytes.length < PREFIX + 33 || bytes.length > PREFIX + MAX_PNG)
      return false;
    if (bytes[0] !== 255 || bytes[1] !== 255) return false;
    let id = "";
    for (let i = 2; i < PREFIX; i++) id += String.fromCharCode(bytes[i]);
    if (!HEX32.test(id)) return false;
    // Stale: nothing pending, another request, or the grant moved on.
    if (!pending || pending.id !== id || pending.epoch !== epoch) return false;
    if (!grant?.on || !viewable() || !id.startsWith(grant.id)) return false;
    const png = bytes.subarray(PREFIX),
      size = pngSize(png);
    if (!size) return false;
    const mine = pending;
    pending = null;
    const url = URL.createObjectURL(new Blob([png], { type: "image/png" }));
    const probe = new Image();
    probe.src = url;
    probe
      .decode()
      .then(() => {
        // Another reset, grant change or request may have happened meanwhile.
        if (epoch !== mine.epoch || !grant?.on || !viewable() || pending)
          throw 0;
        if (view) URL.revokeObjectURL(view.url);
        view = { url, until: Date.now() + T.view };
        set(
          ui.meta,
          "textContent",
          "Snapshot · " + size.w + " × " + size.h + " px · lossless",
        );
        ui.img.src = url;
        ui.card.hidden = false;
        ui.close.focus({ preventScroll: true });
        arm(false);
        ui.note.hidden = true;
        paint();
      })
      .catch((reason) => {
        URL.revokeObjectURL(url);
        if (reason === 0) return;
        note("That detail could not be shown.");
        paint();
      });
    return true;
  }

  // -------------------------------------------------------------- presenter
  const signature = (track) => {
    const s = track.getSettings?.() || {};
    return [track.label, s.displaySurface, s.deviceId].join("|");
  };

  function releaseCapture() {
    if (!share) return;
    share.cap = null;
    if (share.video) {
      share.video.pause();
      share.video.srcObject = null;
      share.video.remove();
      share.video = null;
    }
  }
  function endShare() {
    if (!share) return;
    if (share.on) speak("deny", share.id);
    releaseCapture();
    share = null;
    paint();
  }
  // Track the share that is on the wire right now; a new share starts closed.
  function follow() {
    const track = media?.tracks?.[2];
    if (!alive(track)) return endShare();
    const sig = signature(track);
    if (!share || share.track !== track || share.sig !== sig) {
      const replaced = !!share;
      releaseCapture();
      share = {
        track,
        sig,
        id: hex(16),
        on: false,
        until: 0,
        views: 0,
        want: false,
        wantAt: 0,
        cap: null,
        video: null,
      };
      served.length = 0;
      // The viewer may hold a grant for the previous share: invalidate it now.
      if (replaced) speak("deny", share.id);
      paint();
    }
    if (share.on && Date.now() > share.until) allow(false, "expired");
  }
  function allow(on, why) {
    if (!share) return;
    share.on = on;
    share.until = on ? Date.now() + T.grant : 0;
    share.want = false;
    if (!on) served.length = 0;
    speak(on ? "allow" : "deny", share.id);
    if (why === "expired")
      note("Sharp detail ended. Allow it again if needed.");
    paint();
  }

  async function frame() {
    const mine = share;
    if (typeof ImageCapture === "function") {
      try {
        mine.cap ||= new ImageCapture(mine.track);
        return await within(mine.cap.grabFrame(), 2500);
      } catch {
        mine.cap = null;
      }
    }
    if (!mine.video) {
      const v = tag("video");
      v.muted = true;
      v.playsInline = true;
      v.style.cssText =
        "position:fixed;left:0;top:0;width:2px;height:2px;opacity:0;pointer-events:none";
      v.srcObject = new MediaStream([mine.track]);
      document.body.append(v);
      mine.video = v;
      v.play().catch(() => {});
    }
    const v = mine.video;
    const stop = Date.now() + 3000;
    while ((!v.videoWidth || v.readyState < 2) && Date.now() < stop)
      await new Promise((r) => setTimeout(r, 40));
    if (!v.videoWidth) throw Error("no frame");
    return createImageBitmap(v);
  }

  async function encode(bitmap, nx, ny) {
    for (const scale of [1, 0.72, 0.5]) {
      const { sx, sy, cw, ch } = cropWindow(
        bitmap.width,
        bitmap.height,
        nx,
        ny,
        scale,
      );
      const canvas =
        typeof OffscreenCanvas === "function"
          ? new OffscreenCanvas(cw, ch)
          : Object.assign(document.createElement("canvas"), {
              width: cw,
              height: ch,
            });
      const g = canvas.getContext("2d", { alpha: false });
      g.imageSmoothingEnabled = false;
      g.drawImage(bitmap, sx, sy, cw, ch, 0, 0, cw, ch);
      const png = canvas.convertToBlob
        ? await canvas.convertToBlob({ type: "image/png" })
        : await new Promise((done) => canvas.toBlob(done, "image/png"));
      if (png && png.size <= SEND_PNG) return png;
    }
    return null;
  }

  async function serve(e) {
    const mine = share,
      born = epoch;
    const stale = () => share !== mine || !mine.on || epoch !== born;
    working = true;
    let bitmap;
    try {
      bitmap = await frame();
      if (stale()) return;
      if (bitmap.width < 16 || bitmap.height < 16) throw Error("tiny");
      const png = await encode(bitmap, e.x, e.y);
      if (stale()) return;
      if (!png) return void speak("miss", e.id);
      const head = new Uint8Array(PREFIX);
      head[0] = head[1] = 255;
      for (let i = 0; i < 32; i++) head[i + 2] = e.id.charCodeAt(i);
      if (!send(new Blob([head, png]))) return;
      mine.views++;
      note(friend() + " looked at a sharp detail of your screen.");
    } catch {
      if (!stale()) speak("miss", e.id);
    } finally {
      bitmap?.close?.();
      working = false;
    }
  }

  // One budget for everything a peer can make us answer; beyond it, stay quiet.
  function overBudget() {
    const now = performance.now();
    while (flood.length && now - flood[0] > SERVE_WINDOW) flood.shift();
    return flood.push(now) > FLOOD_MAX;
  }
  function peerAsk(e) {
    if (!HEX32.test(e.id) || !ctx.paired || overBudget()) return;
    const now = performance.now();
    follow();
    if (!share) return speak("miss", e.id);
    // An ask for another share, or while closed, only learns the current state.
    if (!share.on || !e.id.startsWith(share.id))
      return speak(share.on ? "allow" : "deny", share.id);
    while (served.length && now - served[0] > SERVE_WINDOW) served.shift();
    if (working || now - lastServe < SERVE_GAP || served.length >= SERVE_MAX)
      return speak("busy", e.id);
    lastServe = now;
    served.push(now);
    serve(e);
  }
  function peerSync() {
    if (!ctx.paired || overBudget()) return;
    follow();
    if (share && ctx.paired) speak(share.on ? "allow" : "deny", share.id);
  }
  function peerRequest() {
    if (!ctx.paired || overBudget()) return;
    follow();
    if (!share) return;
    if (share.on) return speak("allow", share.id);
    const now = Date.now();
    if (share.want && now - share.wantAt < 60e3) return;
    share.want = true;
    share.wantAt = now;
    notify(
      friend() +
        " would like sharp detail of your screen. Use Allow detail in the viewer to let them.",
    );
    paint();
  }

  // ---------------------------------------------------------------- exports
  function event(e) {
    if (
      !e ||
      e.type !== "lens" ||
      !/^[a-z]{1,16}$/.test(e.kind) ||
      !ascii(e.id) ||
      !unit(e.x) ||
      !unit(e.y)
    )
      return;
    try {
      switch (e.kind) {
        case "allow":
          return peerAllow(e);
        case "deny":
          return peerDeny(e);
        case "busy":
          return peerReply(e, "Too many requests. Try again in a moment.");
        case "miss":
          return peerReply(e, "That spot could not be captured. Try again.");
        case "ask":
          return peerAsk(e);
        case "sync":
          return peerSync();
        case "request":
          return peerRequest();
      }
    } catch {
      /* A bad message never breaks the call. */
    }
  }

  function reset() {
    epoch++;
    releaseCapture();
    share = null;
    grant = null;
    wantArm = 0;
    working = false;
    pending = null;
    served.length = 0;
    flood.length = 0;
    lastServe = lastAsk = lastRequest = -Infinity;
    closeView();
    arm(false);
    clearTimeout(noteTimer);
    if (built) ui.note.hidden = true;
    paint();
  }

  function render(next) {
    Object.assign(ctx, next);
    if (!build()) return;
    if (!ctx.paired && wasPaired) reset();
    wasPaired = ctx.paired;
    if (ctx.remoteScreen !== wasRemote) {
      wasRemote = ctx.remoteScreen;
      grant = null;
      dropView();
      if (ctx.remoteScreen && ctx.paired) speak("sync", "-");
    }
    if (!viewable() && (armed || view || pending)) dropView();
    follow();
    paint();
  }

  setInterval(() => {
    if (!built) return;
    const now = Date.now();
    follow();
    if (grant?.on && now > grant.until) {
      grant.on = false;
      dropView(friend() + "’s sharp detail ended. Ask them to allow it again.");
    }
    if (pending && now - pending.at > T.pending) {
      pending = null;
      note("No reply. " + friend() + "’s screen may be busy.");
    }
    if (view && now > view.until) closeView();
    paint();
  }, 1000);

  return { render, event, receive, reset };
}
