// Direct messages live in the current browser profile. Only a saved contact
// can receive mail. A receipt means the receiver committed the encrypted row.
const $ = (id) => document.getElementById(id);
const encode = (text) => new TextEncoder().encode(text);
const keyOf = (c) => c.address.split("@")[0];
const choices = ["👍", "❤️", "😂", "🎉"];
const request = (req) =>
  new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
async function openStore(sealed) {
  const socket = new WebSocket("ws://" + location.host + "/history-key");
  socket.binaryType = "arraybuffer";
  const raw = await new Promise((resolve, reject) => {
    socket.onopen = () => socket.send(sealed);
    socket.onmessage = (e) => resolve(e.data);
    socket.onclose = socket.onerror = () =>
      reject(Error("History key unavailable"));
  });
  socket.close();
  const key = await crypto.subtle.importKey("raw", raw, "AES-GCM", false, [
    "encrypt",
    "decrypt",
  ]);
  const fingerprint = await crypto.subtle.digest("SHA-256", raw);
  new Uint8Array(raw).fill(0);
  const opening = indexedDB.open(
    "vesper.history." +
      Array.from(new Uint8Array(fingerprint).slice(0, 16)).join("-"),
    1,
  );
  opening.onupgradeneeded = () => {
    const store = opening.result.createObjectStore("mail", {
      autoIncrement: true,
      keyPath: "seq",
    });
    store.createIndex("thread", "peer");
    store.createIndex("pending", "pending");
    store.createIndex("identity", ["peer", "side", "id"], { unique: true });
  };
  const db = await request(opening);
  const binding = (r) => ({
    name: "AES-GCM",
    iv: r.iv,
    additionalData: encode(JSON.stringify([r.peer, r.side, r.id])),
  });
  async function unpack(row) {
    const raw = await crypto.subtle.decrypt(binding(row), key, row.cipher);
    return {
      ...JSON.parse(new TextDecoder().decode(raw)),
      mine: row.side === 1,
      pending: !!row.pending,
    };
  }
  function write(action) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction("mail", "readwrite", { durability: "strict" });
      tx.onabort = () => reject(tx.error);
      let value = false;
      tx.oncomplete = () => resolve(value);
      action(tx.objectStore("mail"), () => {
        value = true;
      });
    });
  }
  const store = () => db.transaction("mail").objectStore("mail");
  return {
    async add(peer, item, mine, queue) {
      const row = {
        peer,
        id: item.id,
        side: mine ? 1 : 0,
        iv: crypto.getRandomValues(new Uint8Array(12)),
      };
      if (queue) row.pending = peer;
      row.cipher = await crypto.subtle.encrypt(
        binding(row),
        key,
        encode(JSON.stringify({ ...item, at: Date.now() })),
      );
      return write((s, done) => {
        const existing = s.index("identity").getKey([peer, row.side, item.id]);
        existing.onsuccess = () => {
          if (existing.result === undefined) {
            s.add(row);
            done();
          }
        };
      });
    },
    async pending(peer) {
      const row = await request(store().index("pending").get(peer));
      if (!row) return;
      const { id, text, reply } = await unpack(row);
      return { id, text, reply };
    },
    delivered(peer, id) {
      return write((s, done) => {
        const r = s.index("identity").get([peer, 1, id]);
        r.onsuccess = () => {
          if (r.result) {
            delete r.result.pending;
            s.put(r.result);
            done();
          }
        };
      });
    },
    async list(peer) {
      const rows = await request(store().index("thread").getAll(peer));
      const items = [];
      for (let offset = 0; offset < rows.length; offset += 100)
        items.push(
          ...(await Promise.all(rows.slice(offset, offset + 100).map(unpack))),
        );
      return items;
    },
    clear(peer) {
      return write((s, done) => {
        const r = s.index("thread").openCursor(peer);
        r.onsuccess = () => {
          const c = r.result;
          if (c) {
            c.delete();
            c.continue();
          } else done();
        };
      });
    },
  };
}
function element(tag, text, cls) {
  const e = document.createElement(tag);
  e.textContent = text;
  if (cls) e.className = cls;
  return e;
}
export function createHistory({
  directory,
  tell,
  ready,
  active,
  show,
  notify,
  room,
  refresh,
}) {
  let identity,
    storage,
    selected,
    revision = 0;
  const busy = new Map(),
    dirty = new Set(),
    unread = new Set();
  const current = () =>
    selected && $("dialog").open && !$("history-pane").hidden ? selected : null;
  const find = (peer) => directory().contacts.find((c) => keyOf(c) === peer);
  function db() {
    const key = directory().key;
    if (!key) throw Error("No key");
    if (!storage || key !== identity) {
      identity = key;
      storage = openStore(key).catch((e) => {
        storage = null;
        throw e;
      });
    }
    return storage;
  }
  // Acquire the per-contact lock before opening the key or encrypting.
  // IndexedDB alone only orders transactions after those awaits. Web Locks
  // also order a clear against other Vesper windows on this origin.
  const pending = new Map();
  function ordered(peer, work) {
    if (navigator.locks?.request)
      return navigator.locks.request("vesper-history-" + peer, work);
    const earlier = pending.get(peer) || Promise.resolve();
    const task = earlier.then(work, work);
    pending.set(peer, task);
    const release = () => {
      if (pending.get(peer) === task) pending.delete(peer);
    };
    task.then(release, release);
    return task;
  }
  function failed() {
    notify(
      "Couldn’t open encrypted history. Check Windows profile and storage space.",
    );
  }
  async function pump() {
    if (!ready()) return;
    const now = Date.now();
    for (const peer of dirty) {
      const c = find(peer);
      if (!c || (busy.get(peer)?.until || 0) > now) continue;
      const ticket = { until: now + 24000 };
      busy.set(peer, ticket);
      try {
        const letter = await ordered(peer, async () =>
          (await db()).pending(peer),
        );
        if (busy.get(peer) !== ticket) continue;
        if (!letter) {
          dirty.delete(peer);
          busy.delete(peer);
          continue;
        }
        ticket.id = letter.id;
        if (
          !find(peer) ||
          !ready() ||
          !tell({ type: "post", address: c.address, letter })
        )
          busy.delete(peer);
      } catch {
        busy.delete(peer);
        dirty.delete(peer);
        failed();
      }
    }
  }
  setInterval(pump, 3500);
  function start() {
    busy.clear();
    dirty.clear();
    for (const c of directory().contacts) dirty.add(keyOf(c));
    pump();
  }
  async function handle(m) {
    const { peer } = m;
    const c = find(peer);
    if (!c) return;
    try {
      const store = await db();
      if (!find(peer)) return;
      if (m.type === "receipt") {
        if (busy.get(peer)?.id !== m.id) return;
        if (!m.ok) {
          busy.set(peer, { until: Date.now() + 5500 });
          return;
        }
        await store.delivered(peer, m.id);
        busy.delete(peer);
        pump();
      } else {
        const fresh = await store.add(peer, m.letter, false, false);
        if (!find(peer)) return;
        tell({ type: "stored", token: m.token });
        if (!fresh) return;
        if (!m.letter.reply && active() === peer) room(m.letter.text, false);
        if (current() !== peer && active() !== peer) {
          unread.add(peer);
          refresh();
          if (!$("dialog").open)
            notify("New message from " + c.name + " · Open Friends");
        }
      }
      if (current() === peer) await render();
    } catch {
      failed();
    }
  }
  function queue(peer, text, reply) {
    return ordered(peer, () => enqueue(peer, text, reply));
  }
  async function enqueue(peer, text, reply) {
    if (!find(peer)) return false;
    const item = { id: crypto.randomUUID(), text, reply };
    await (await db()).add(peer, item, true, true);
    if (!find(peer)) return false;
    dirty.add(peer);
    if (!reply && active() === peer) room(text, true);
    if (!busy.get(peer)?.id) busy.delete(peer);
    pump();
    if (current() === peer) await render();
    return true;
  }
  async function render() {
    const peer = current(),
      v = ++revision;
    if (!peer) return;
    const list = $("history-list");
    const items = await (await db()).list(peer);
    if (v !== revision || peer !== current()) return;
    const q = $("history-search").value.trim().toLowerCase();
    const reactions = new Map();
    for (const r of items) if (r.reply) reactions.set(r.reply + r.mine, r.text);
    const nearEnd =
      list.scrollTop + list.clientHeight >= list.scrollHeight - 42;
    const rows = document.createDocumentFragment();
    for (const item of items) {
      if (
        item.reply ||
        !(item.file?.name || item.text).toLowerCase().includes(q)
      )
        continue;
      const row = element("article", "", "letter" + (item.mine ? " mine" : ""));
      const date = new Date(item.at);
      row.append(
        element(
          "small",
          (item.mine ? "You" : find(peer)?.name) +
            " · " +
            date.toLocaleString(undefined, {
              month: "short",
              day: "numeric",
              hour: "2-digit",
              minute: "2-digit",
            }) +
            (item.mine && !item.file
              ? item.pending
                ? " · Queued"
                : " · Delivered"
              : ""),
        ),
      );
      if (item.file) {
        const f = item.file;
        row.append(
          element("b", f.name),
          element("small", f.size.toLocaleString() + " bytes · File record"),
        );
        if (f.digest) row.append(element("code", f.digest));
      } else {
        row.append(element("p", item.text));
        const bar = element("div", "", "reactions");
        for (const symbol of choices) {
          const own = reactions.get(item.id + true) === symbol;
          const other = reactions.get(item.id + false) === symbol;
          const b = element("button", symbol + (other && own ? " 2" : ""));
          b.setAttribute("aria-pressed", String(own));
          b.title = other ? "Your friend reacted" : "React";
          if (other) b.classList.add("their-reaction");
          b.onclick = () =>
            queue(peer, own ? "" : symbol, item.id).catch(failed);
          bar.append(b);
        }
        row.append(bar);
      }
      rows.append(row);
    }
    if (!rows.childNodes.length)
      rows.append(
        element(
          "small",
          q
            ? "No matches"
            : "Start a conversation. You can write even when your friend is away.",
          "history-empty",
        ),
      );
    list.replaceChildren(rows);
    if (!q && nearEnd) list.scrollTop = list.scrollHeight;
  }
  $("history-form").onsubmit = async (e) => {
    e.preventDefault();
    const peer = current(),
      draft = $("history-draft"),
      value = draft.value;
    if (!value.trim() || !peer || draft.disabled) return;
    draft.disabled = true;
    try {
      if ((await queue(peer, value.trim())) && current() === peer)
        draft.value = "";
    } catch {
      failed();
    } finally {
      draft.disabled = false;
      draft.focus();
    }
  };
  $("history-draft").onkeydown = (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      $("history-form").requestSubmit();
    }
  };
  $("history-search").oninput = () => render().catch(failed);
  $("history-back").onclick = () => $("friends").click();
  $("history-clear").onclick = async () => {
    const peer = current();
    if (
      !peer ||
      !confirm(
        "Clear local history and unsent messages for this friend? Messages already in transit may still arrive.",
      )
    )
      return;
    try {
      await forget(peer);
      await render();
    } catch {
      failed();
    }
  };
  function forget(peer) {
    return ordered(peer, async () => {
      dirty.delete(peer);
      busy.delete(peer);
      unread.delete(peer);
      revision++;
      await (await db()).clear(peer);
      refresh();
    });
  }
  return {
    start,
    handle: (m) => ordered(m.peer, () => handle(m)).catch(failed),
    unread,
    queue,
    forget,
    open(c) {
      selected = keyOf(c);
      unread.delete(selected);
      refresh();
      $("history-search").value = $("history-draft").value = "";
      $("history-list").replaceChildren();
      show("history", c.name);
      render().catch(failed);
      $("history-draft").focus();
    },
    file(file, mine) {
      const peer = active();
      if (!peer) return;
      const { name, size, digest } = file;
      ordered(peer, async () => {
        if (!find(peer)) return;
        return (await db()).add(
          peer,
          { id: crypto.randomUUID(), file: { name, size, digest } },
          mine,
          false,
        );
      })
        .then(() => {
          if (peer === current()) return render();
        })
        .catch(failed);
    },
  };
}
