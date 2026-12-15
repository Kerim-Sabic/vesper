import { createHistory } from "./history.js";
import { icon } from "./icons.js";
const $ = (id) => document.getElementById(id);
const storage = "vesper.contacts.2";
const keyOf = (address) => address.split("@")[0];
export function createFriends({
  show,
  notify,
  busy,
  paired,
  send,
  connect,
  disconnect,
  peerName,
  room,
  onRing,
}) {
  let directory = { key: "", contacts: [] };
  let phone,
    address,
    ring,
    dial,
    pending,
    offered,
    peer,
    timer,
    generation = 0,
    failures = 0;
  let locked = false,
    friendName = "",
    answering = false;
  const saved = (peer) => ({ peer, key: directory.key });
  const modal = $("dialog");
  const open = (pane) => modal.open && !$(pane + "-pane").hidden;
  try {
    const d = JSON.parse(localStorage.getItem(storage));
    if (d?.key && Array.isArray(d.contacts)) directory = d;
  } catch {}
  function tell(obj) {
    if (phone?.readyState !== 1) return false;
    phone.send(JSON.stringify(obj));
    return true;
  }
  const activePeer = () => (paired() && peer && find(peer) ? peer : null);
  const history = createHistory({
    directory: () => directory,
    tell,
    ready: () => !!address,
    active: activePeer,
    show,
    notify,
    room,
    refresh: render,
  });
  function save(next) {
    try {
      localStorage.setItem(storage, JSON.stringify(next));
      directory = next;
      tell({
        type: "allow",
        ids: directory.contacts.map((c) => keyOf(c.address)),
      });
      return true;
    } catch {
      notify("Allow local storage to save friends on this PC.");
      return false;
    }
  }
  const find = (id) => directory.contacts.find((c) => keyOf(c.address) === id);
  const label = (c) => c.name + " · " + keyOf(c.address).slice(0, 8);
  function render() {
    const enabled = !!address;
    const active = paired();
    const c = peer && find(peer);
    $("friends").classList.toggle("waiting", !!pending && !offered);
    const action = active
      ? c
        ? "Friends"
        : pending
          ? "Accept friend"
          : offered
            ? "Request sent"
            : "Add friend"
      : "Friends";
    $("friends").querySelector("span").textContent = action;
    $("friends").title = action;
    $("friends").setAttribute("aria-label", action);
    $("friend-option").hidden = !active || !!c;
    $("friend-prompt").textContent = pending
      ? (friendName || peerName()) +
        " wants to save you as a friend. Verify their key before accepting."
      : offered
        ? "Waiting for " + peerName() + " to accept."
        : "Save " + peerName() + " for future calls?";
    $("friend-key").textContent = pending
      ? "Their key · " + keyOf(pending).slice(0, 16)
      : "";
    $("my-key").textContent =
      address && active ? "Your key · " + keyOf(address).slice(0, 16) : "";
    $("reset-key").hidden = !locked;
    $("offer").textContent = pending
      ? "Accept friend request"
      : "Send friend request";
    $("offer").disabled = locked || !!offered || (!enabled && failures === 0);
    $("directory-info").textContent = directory.contacts.length
      ? enabled
        ? "Ready for calls while Vesper is open."
        : "Connecting to the calling service…"
      : active
        ? "Only save people you trust. Both of you must agree."
        : "Invite a friend once, then choose Add friend during the call.";
    if (failures && !enabled)
      $("directory-info").textContent =
        "Saved calls unavailable. Check your network or use an invite code.";
    if (locked)
      $("directory-info").textContent =
        "Windows couldn’t open this calling identity. You can still use one-time invites.";
    $("friends").classList.toggle("new-mail", history.unread.size > 0);
    $("contact-list").replaceChildren();
    for (const contact of directory.contacts) {
      const row = document.createElement("div"),
        av = document.createElement("span"),
        text = document.createElement("div"),
        name = document.createElement("strong"),
        key = document.createElement("small");
      row.className = "contact";
      av.className = "avatar peer";
      av.textContent = Array.from(contact.name)[0].toUpperCase();
      name.textContent = contact.name;
      key.textContent = keyOf(contact.address).slice(0, 8);
      key.title = keyOf(contact.address);
      text.append(name, key);
      const call = document.createElement("button"),
        forget = document.createElement("button");
      call.className = "primary call-friend";
      call.textContent =
        active && peer === keyOf(contact.address) ? "In call" : "Call";
      call.disabled = !enabled || busy();
      call.onclick = () => {
        if (busy() || !address) return;
        dial = { ...contact, token: crypto.randomUUID() };
        $("ring-name").textContent = label(contact);
        $("answer").hidden = true;
        $("reject").textContent = "Cancel call";
        show("ring", "Calling…");
        connect({ type: "host", saved: saved(keyOf(contact.address)) });
        clearTimeout(timer);
        timer = setTimeout(
          () => finishDial("No answer. Both of you need Vesper open."),
          55000,
        );
      };
      const message = document.createElement("button");
      message.className = "message-friend";
      message.classList.toggle(
        "new-mail",
        history.unread.has(keyOf(contact.address)),
      );
      message.title = "Messages with " + contact.name;
      message.setAttribute("aria-label", message.title);
      message.append(icon("chat"));
      message.onclick = () => history.open(contact);
      forget.className = "icon";
      forget.append(icon("close"));
      forget.title = "Forget " + contact.name;
      forget.setAttribute("aria-label", forget.title);
      forget.onclick = () => {
        if (
          !confirm(
            "Forget " +
              contact.name +
              " and clear local messages? You’ll need another invite to reconnect.",
          )
        )
          return;
        if (
          save({
            ...directory,
            contacts: directory.contacts.filter((x) => x !== contact),
          })
        ) {
          history
            .forget(keyOf(contact.address))
            .catch(() => notify("Couldn’t clear local history."));
          if (peer === keyOf(contact.address)) {
            peer = pending = offered = null;
          }
          render();
        }
      };
      row.append(av, text, message, call, forget);
      $("contact-list").append(row);
    }
  }
  function start() {
    if (locked || (phone && phone.readyState < 2)) return;
    const ws = (phone = new WebSocket("ws://" + location.host + "/phone"));
    ws.onopen = () =>
      ws.send(JSON.stringify({ type: "init", key: directory.key }));
    ws.onmessage = ({ data }) => {
      if (ws !== phone) return;
      const m = JSON.parse(data);
      switch (m.type) {
        case "receipt":
        case "mail":
          return history.handle(m);
        case "locked":
          locked = true;
          break;
        case "answered":
          if (
            !answering ||
            ring?.token !== m.token ||
            !open("ring") ||
            busy() ||
            !find(ring.id)
          )
            return;
          peer = ring.id;
          ring = null;
          answering = false;
          connect({ type: "join", code: m.code, saved: saved(peer) });
          break;
        case "ready":
          if (!save({ ...directory, key: m.key })) {
            ws.close();
            return;
          }
          failures = 0;
          address = m.address;
          history.start();
          if (offered === true && paired()) offer();
          break;
        case "ring": {
          const c = find(m.id);
          if (
            !c ||
            busy() ||
            ring ||
            (modal.open && !open("friends") && !open("history"))
          ) {
            tell({ type: "answer", token: m.token, accept: false });
            return;
          }
          ring = m;
          answering = false;
          $("ring-name").textContent = label(c);
          $("answer").hidden = false;
          $("reject").textContent = "Decline";
          show("ring", "Incoming call");
          document.title = c.name + " is calling · Vesper";
          onRing(c.name);
          signal();
          break;
        }
        case "cancelled":
          if (ring?.token === m.token) {
            ring = null;
            clearTimeout(timer);
            modal.close();
            document.title = "Vesper";
            notify("Missed call.");
          }
          break;
        case "reply":
          if (dial?.token !== m.token) return;
          if (m.status === "accepted") show("ring", "Connecting…");
          else
            finishDial(
              m.status === "declined"
                ? "Call declined or busy."
                : "Unavailable. Ask your friend to open Vesper.",
            );
          break;
      }
      render();
    };
    ws.onclose = () => {
      if (ws !== phone) return;
      phone = null;
      address = null;
      failures++;
      if (ring) {
        ring = null;
        clearTimeout(timer);
        modal.close();
      }
      if (dial) finishDial("Call service disconnected.");
      if (offered === true) offered = false;
      render();
      if (!locked && (directory.contacts.length || open("friends"))) {
        const epoch = generation;
        setTimeout(
          () => {
            if (
              epoch === generation &&
              (directory.contacts.length || open("friends"))
            )
              start();
          },
          Math.min(30000, 3000 * failures),
        );
      }
    };
  }
  function signal() {
    if (!ring) return;
    try {
      const ctx = new AudioContext();
      if (ctx.state === "running") {
        const at = ctx.currentTime;
        [523.25, 659.25].forEach((hz, i) => {
          const o = ctx.createOscillator(),
            g = ctx.createGain(),
            t = at + i * 0.155;
          o.frequency.value = hz;
          g.gain.setValueAtTime(0, t);
          g.gain.linearRampToValueAtTime(0.055, t + 0.02);
          g.gain.exponentialRampToValueAtTime(0.0001, t + 0.4);
          o.connect(g).connect(ctx.destination);
          o.start(t);
          o.stop(t + 0.42);
        });
        setTimeout(() => ctx.close(), 700);
      } else ctx.close();
    } catch {}
    timer = setTimeout(signal, 3500);
  }
  function finishDial(reason) {
    if (!dial) return;
    dial = null;
    clearTimeout(timer);
    tell({ type: "cancel" });
    if (open("ring")) modal.close();
    disconnect(reason);
  }
  function answer(accept) {
    if (!ring) return;
    clearTimeout(timer);
    document.title = "Vesper";
    answering = accept;
    if (!tell({ type: "answer", token: ring.token, accept }) || !accept) {
      ring = null;
      answering = false;
      modal.close();
      return;
    }
    $("answer").hidden = true;
    $("reject").textContent = "Cancel call";
    show("ring", "Connecting…");
  }
  $("reset-key").onclick = () => {
    if (
      !locked ||
      !confirm(
        "Reset this calling identity? Contacts will be cleared and encrypted history will become inaccessible. Exchange new invites to add them again.",
      )
    )
      return;
    if (!save({ key: "", contacts: [] })) return;
    locked = false;
    failures = 0;
    generation++;
    offered = pending = peer = null;
    friendName = "";
    start();
    render();
  };
  function commit() {
    if (!offered || !pending || offered === true) return;
    const id = keyOf(pending),
      friend = {
        address: pending,
        name: find(id)?.name || friendName || peerName(),
      };
    if (
      !save({
        ...directory,
        contacts: [
          friend,
          ...directory.contacts.filter((x) => keyOf(x.address) !== id),
        ],
      })
    )
      return;
    peer = id;
    history.start();
    pending = offered = null;
    render();
    if (open("friends")) modal.close();
    notify(friend.name + " saved. You can call from Friends.");
  }
  function offer() {
    if (!paired() || directory.contacts.length >= 128)
      return notify("Your contact list is full.");
    if (!address) {
      offered = true;
      start();
      render();
      return;
    }
    friendName ||= peerName();
    if (!send({ type: "save", address, key: directory.key })) return;
    offered = address;
    if (pending) commit();
    else render();
  }
  $("friends").onclick = () => {
    show("friends", paired() ? "Call again" : "Friends");
    if (paired() || directory.contacts.length) start();
    render();
  };
  $("offer").onclick = offer;
  $("answer").onclick = () => answer(true);
  $("reject").onclick = () => modal.close();
  modal.addEventListener("close", () => {
    if (modal.open) return;
    if (ring) answer(false);
    if (dial) finishDial();
    else if (peer && !paired() && busy()) disconnect();
  });
  window.addEventListener("pagehide", () => {
    generation++;
    const old = phone;
    phone = null;
    old?.close();
  });
  if (directory.contacts.length) start();
  render();
  return {
    invite(code, proof) {
      if (!dial) return false;
      if (
        !tell({
          type: "dial",
          token: dial.token,
          address: dial.address,
          code,
          proof,
        })
      )
        finishDial("Cannot reach the calling service.");
      return true;
    },
    connected() {
      if (dial) {
        peer = keyOf(dial.address);
        dial = null;
        clearTimeout(timer);
      }
      if (open("ring")) modal.close();
      render();
    },
    card(value) {
      if (
        pending ||
        peer ||
        !paired() ||
        !/^[0-9a-f]{64}@[^\s@]{1,175}$/.test(value)
      )
        return;
      friendName ||= peerName();
      pending = value;
      if (offered && offered !== true) commit();
      else {
        if (!open("friends"))
          notify(
            peerName() + " sent a friend request. Open Friends to accept.",
          );
        render();
      }
    },
    reset() {
      if (dial) tell({ type: "cancel" });
      if (!ring) clearTimeout(timer);
      dial = peer = pending = offered = null;
      friendName = "";
      answering = false;
      if (open("ring") || open("friends")) modal.close();
      render();
    },
    activePeer,
    history,
    savedName: () => (peer ? find(peer)?.name : null),
    refresh: render,
  };
}
