const paths = {
  lock: "M6 10h12a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2ZM7.5 10V7a4.5 4.5 0 0 1 9 0v3M12 14v3",
  sun: "M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4M17.6 17.6 19 19M19 5l-1.4 1.4M6.4 17.6 5 19",
  moon: "M20.8 13A9 9 0 0 1 11 3.2 9 9 0 1 0 20.8 13Z",
  gear: "M9.5 3l.6-1h3.8l.7 2.1 2.5 1.5 2.3-.5 1.9 3.3-1.5 1.8v3.6l1.5 1.8-1.9 3.3-2.3-.5-2.5 1.5-.7 2.1h-3.8l-.7-2.1-2.5-1.5-2.3.5-1.9-3.3 1.5-1.8v-3.6L2.7 8.4l1.9-3.3 2.3.5 2.5-1.5.1-1.1ZM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0",
  chat: "M21 14a5 5 0 0 1-5 5H9l-5.5 3 .8-5.2A5 5 0 0 1 3 13.5v-5A5 5 0 0 1 8 3.5h8a5 5 0 0 1 5 5ZM8 9h8m-8 4h5",
  folder:
    "M2.5 7V5.5A1.5 1.5 0 0 1 4 4h5l2.3 2.5H20A1.5 1.5 0 0 1 21.5 8v10a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2ZM3 10h18",
  close: "m6 6 12 12M18 6 6 18",
  collapse:
    "M5 3.5h14a2 2 0 0 1 2 2v13a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-13a2 2 0 0 1 2-2ZM14.5 4v16",
  add: "M12 5v14M5 12h14",
  invite:
    "M14 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M2 20v-1a5 5 0 0 1 5-5h5a5 5 0 0 1 5 5v1M19 7v6m-3-3h6",
  join: "M13 4h5a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-5M3 12h12M10 7l5 5-5 5",
  mic: "M9 5a3 3 0 0 1 6 0v7a3 3 0 0 1-6 0ZM5 11v1a7 7 0 0 0 14 0v-1m-7 8v3",
  mute: "M9 5a3 3 0 0 1 6 0v5M9 9v3a3 3 0 0 0 5 2M5 11v1a7 7 0 0 0 12 5m2-3v-3m-7 8v3M3 3l18 18",
  camera:
    "M4 5.5h10a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2ZM16 10l6-3v10l-6-3",
  nocam:
    "M9 5.5h5a2 2 0 0 1 2 2V12l6-5v10l-4-2M3.5 5.5A2 2 0 0 0 2 7.5v9a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2M2 2l20 20",
  screen:
    "M5 18a2.5 2.5 0 0 1-2.5-2.5V6A2.5 2.5 0 0 1 5 3.5h14A2.5 2.5 0 0 1 21.5 6v9.5A2.5 2.5 0 0 1 19 18M12 21V9m-4 4 4-4 4 4",
  down: "m6 9 6 6 6-6",
  up: "m6 15 6-6 6 6",
  leave:
    "M2.2 12.4c4.7-5 14.9-5 19.6 0a2 2 0 0 1 0 2.7l-1.6 1.6a1.8 1.8 0 0 1-2 .3l-3.2-1.8v-3a13 13 0 0 0-6 0v3L5.8 17a1.8 1.8 0 0 1-2-.3l-1.6-1.6a2 2 0 0 1 0-2.7Z",
  send: "m21 3-6.8 18-3.8-7.4L3 10l18-7ZM10.4 13.6 21 3",
  scene:
    "M4.5 3h15A1.5 1.5 0 0 1 21 4.5v15a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 19.5v-15A1.5 1.5 0 0 1 4.5 3ZM3 17l5-5 3.5 3.5L16 10l5 6M9.7 8a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 1 1 3.4 0",
  clip: "M21 11 12 20a6 6 0 0 1-8.5-8.5l9-9a4 4 0 0 1 5.7 5.7l-9 9a2 2 0 0 1-2.8-2.8l8.3-8.3",
  download: "M12 3v12m5-5-5 5-5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4",
  expand: "M4 9V4h5m6 0h5v5M4 15v5h5m6 0h5v-5",
  copy: "M8 10a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2ZM15 5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2",
  check: "M4 12.5 9.5 18 20 7",
  pulse: "M2 12h4l4-9 4 18 4-9h4",
  swap: "M3 8h17l-4-4M21 16H4l4 4",
  person:
    "M16.5 7a4.5 4.5 0 1 1-9 0 4.5 4.5 0 1 1 9 0ZM4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1",
};
export function icon(name) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg"),
    path = document.createElementNS(ns, "path");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  path.setAttribute("d", paths[name]);
  svg.append(path);
  return svg;
}
export function mark(el, name) {
  const old = el.querySelector("svg");
  if (old) old.replaceWith(icon(name));
  else el.prepend(icon(name));
}
document.querySelectorAll("[data-i]").forEach((el) => mark(el, el.dataset.i));
