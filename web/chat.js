import { icon } from "./icons.js";
const $ = (id) => document.getElementById(id);
const size = (n) =>
  n < 1024
    ? n + " B"
    : n < 1048576
      ? (n / 1024).toFixed(1) + " KiB"
      : (n / 1048576).toFixed(1) + " MiB";
const limit = 64 * 1024 * 1024;
function tag(type, text, cls) {
  const el = document.createElement(type);
  if (text != null) el.textContent = text;
  if (cls) el.className = cls;
  return el;
}
const timestamp = () =>
  new Date().toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
  });
export function createChat({ send, notify, paired, who, panel }) {
  let fileTab = false,
    pending = null,
    bytes = 0;
  const transfers = [],
    seen = new Set();
  function display() {
    $("chat-tab").setAttribute("aria-pressed", String(!fileTab));
    $("files-tab").setAttribute("aria-pressed", String(fileTab));
    $("files").hidden = !fileTab;
    $("messages").hidden = fileTab;
    $("empty").hidden = $(fileTab ? "files" : "messages").childElementCount > 0;
    $("empty-title").textContent = fileTab ? "Shared files" : "Room chat";
    $("empty-copy").textContent = fileTab
      ? "Drop a file here or use the paperclip. Up to 64 MiB per file."
      : paired()
        ? "Say hello. Messages stay in this window until you close it or start a new session."
        : "Messages and files shared during your call will appear here.";
    $("send").disabled = !$("draft").value.trim();
  }
  function change(files) {
    fileTab = files;
    display();
    $("timeline").scrollTop = $("timeline").scrollHeight;
  }
  $("chat-tab").onclick = () => change(false);
  $("files-tab").onclick = () => change(true);
  function attach(content, mine = false) {
    const row = tag("div", null, "entry");
    const name = who(mine),
      av = tag(
        "div",
        Array.from(name)[0].toUpperCase(),
        mine ? "avatar self" : "avatar peer",
      );
    const body = tag("div"),
      author = tag("div", null, "author");
    author.append(tag("b", name), tag("time", timestamp()));
    body.append(author, content);
    row.append(av, body);
    $("messages").append(row);
    if ($("messages").childElementCount > 240)
      $("messages").firstChild.remove();
    display();
    if (!mine && document.body.classList.contains("no-panel"))
      $("chat-toggle").classList.add("unread");
    $("timeline").scrollTop = $("timeline").scrollHeight;
  }
  function message(text, mine = false) {
    attach(tag("p", text), mine);
  }
  function record(file, blob, mine) {
    const url = URL.createObjectURL(blob);
    const link = tag("a", null, "attachment");
    link.href = url;
    link.download = file.name;
    link.title = "Download " + file.name + " · SHA-256 " + file.digest;
    const title = tag("span", file.name);
    const status = tag(
      "small",
      size(file.size) + (mine ? " · Sent" : " · Verified"),
    );
    title.append(status);
    link.append(title, icon("download"));
    const copy = link.cloneNode(true);
    $("files").prepend(copy);
    transfers.push({ id: file.id, url, link, copy, n: file.size });
    bytes += file.size;
    while (bytes > limit * 2 || transfers.length > 60) {
      const old = transfers.shift();
      bytes -= old.n;
      URL.revokeObjectURL(old.url);
      old.copy.remove();
      old.link.replaceWith(tag("small", "File expired"));
    }
    attach(link, mine);
    if (seen.has(file.id)) verified(file.id);
  }
  function verified(id) {
    const file = transfers.find((f) => f.id === id);
    if (!file) {
      if (seen.size < 60) seen.add(id);
      return;
    }
    for (const el of [file.copy, file.link])
      el.querySelector("small").textContent = size(file.n) + " · Verified";
  }
  async function upload(file) {
    if (!paired()) return notify("Connect with a friend to send files.");
    if (pending) return notify("Another file is still sending.");
    if (file.size > limit) return notify("Choose a file under 64 MiB.");
    const name = new TextEncoder().encode(file.name);
    if (
      name.length > 512 ||
      /[\\/:\x00-\x1f\u202a-\u202e\u2066-\u2069]/.test(file.name)
    )
      return notify("Rename this file before sending.");
    const head = new Uint8Array([name.length >> 8, name.length & 255]);
    pending = file;
    $("transfer").textContent = "Sending " + size(file.size) + "…";
    $("transfer").hidden = false;
    if (!send(new Blob([head, name, file]))) finish();
  }
  function finish(meta) {
    if (meta && pending) record(meta, pending, true);
    if (!meta && pending) notify("File could not be sent.");
    pending = null;
    $("transfer").hidden = true;
  }
  function receive(buffer) {
    const length = new DataView(buffer).getUint16(0);
    const meta = JSON.parse(
      new TextDecoder().decode(new Uint8Array(buffer, 2, length)),
    );
    const blob = new Blob([new Uint8Array(buffer, length + 2)], {
      type: "application/octet-stream",
    });
    if (meta.size !== blob.size) return;
    record(meta, blob, false);
    send({ type: "seen", id: meta.id });
  }
  $("composer").onsubmit = (e) => {
    e.preventDefault();
    const text = $("draft").value.trim();
    if (!text) return;
    if (!send({ type: "chat", text }))
      return notify("Connect with a friend to send a message.");
    message(text, true);
    $("draft").value = "";
    $("draft").style.height = "";
    change(false);
  };
  $("draft").onkeydown = (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      $("composer").requestSubmit();
    }
  };
  $("draft").oninput = () => {
    $("draft").style.height = "36px";
    $("draft").style.height = $("draft").scrollHeight + "px";
    display();
  };
  $("attach").onclick = () =>
    paired()
      ? $("file").click()
      : notify("Connect with a friend to share a file.");
  $("file").onchange = (e) => {
    if (e.target.files[0]) upload(e.target.files[0]);
    e.target.value = "";
  };
  document.ondragover = (e) => {
    if (e.dataTransfer.types.includes("Files")) {
      e.preventDefault();
      document.body.classList.add("drag");
    }
  };
  document.ondragleave = (e) => {
    if (!e.relatedTarget) document.body.classList.remove("drag");
  };
  document.ondrop = (e) => {
    e.preventDefault();
    document.body.classList.remove("drag");
    if (e.dataTransfer.files.length === 1) {
      panel(true);
      upload(e.dataTransfer.files[0]);
    } else notify("Drop one file at a time.");
  };
  function clear() {
    transfers.forEach((f) => URL.revokeObjectURL(f.url));
    transfers.length = 0;
    bytes = 0;
    seen.clear();
    pending = null;
    $("messages").replaceChildren();
    $("files").replaceChildren();
    $("draft").value = "";
    $("transfer").hidden = true;
    change(false);
  }
  display();
  return { clear, display, receive, message, finish, verified, upload };
}
