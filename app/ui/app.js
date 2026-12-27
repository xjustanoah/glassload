"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const win = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

// ---- Anzeigehilfen ----

const nf = (digits) => new Intl.NumberFormat("de-DE", { maximumFractionDigits: digits, minimumFractionDigits: digits });
const [n0, n1, n2] = [nf(0), nf(1), nf(2)];

function size(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let u = 0;
  while (bytes >= 1024 && u < units.length - 1) { bytes /= 1024; u++; }
  const f = u < 2 ? n0 : u === 2 ? n1 : n2;
  return `${f.format(bytes)} ${units[u]}`;
}

function duration(s) {
  if (s >= 86400) return `${Math.floor(s / 86400)} T ${Math.floor((s % 86400) / 3600)} Std`;
  if (s >= 3600) return `${Math.floor(s / 3600)} Std ${Math.floor((s % 3600) / 60)} Min`;
  if (s >= 60) return `${Math.floor(s / 60)} Min ${s % 60} s`;
  return `${s} s`;
}

const KINDS = {
  video: "mp4 mkv avi mov webm wmv m4v flv ts mpg mpeg",
  audio: "mp3 flac wav ogg opus m4a aac wma",
  image: "jpg jpeg png gif webp svg bmp tif tiff heic avif psd",
  doc: "pdf doc docx xls xlsx ppt pptx odt ods txt rtf epub csv md",
  app: "exe msi msix appx apk jar bat",
  zip: "zip rar 7z tar gz bz2 xz zst iso img cab",
};
const BY_EXT = new Map(Object.entries(KINDS).flatMap(([k, v]) => v.split(" ").map((e) => [e, k])));

function category(it) {
  if (it.kind === "torrent") return "torrent";
  return BY_EXT.get(it.name.split(".").pop().toLowerCase()) ?? "file";
}

function icon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", `#i-${name}`);
  svg.append(use);
  return svg;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function toast(text, bad = false) {
  const t = el("div", bad ? "toast bad" : "toast", text);
  $("toasts").append(t);
  setTimeout(() => t.remove(), bad ? 8000 : 4000);
}

/** Ruft Rust auf und zeigt Fehler an, statt sie zu verschlucken. */
async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(String(e), true);
  }
}

// ---- Ansichten ----

const FILTERS = [
  { id: "all", icon: "all", label: "Alle", test: () => true },
  { id: "active", icon: "active", label: "Laufend", test: (i) => i.status === "running" || i.status === "queued" },
  { id: "stopped", icon: "pause", label: "Angehalten", test: (i) => i.status === "paused" || i.status === "error" },
  { id: "done", icon: "done", label: "Fertig", test: (i) => i.status === "done" },
  { group: "Dateitypen" },
  ...[["video", "Videos"], ["audio", "Musik"], ["image", "Bilder"], ["doc", "Dokumente"], ["app", "Programme"], ["zip", "Archive"], ["torrent", "Torrents"], ["file", "Sonstiges"]]
    .map(([k, label]) => ({ id: k, icon: k, label, test: (i) => category(i) === k })),
];

let snap = { items: [], speed: 0, upSpeed: 0, active: 0 };
let settings = null;
let filter = FILTERS[0];

for (const f of FILTERS) {
  if (f.group) {
    $("filters").append(el("h3", "", f.group));
    continue;
  }
  const b = el("button", "nav");
  f.count = el("b");
  b.append(icon(f.icon), el("span", "", f.label), f.count);
  b.onclick = () => { filter = f; render(); };
  f.button = b;
  $("filters").append(b);
}

// ---- Liste ----

const rows = new Map();

function makeRow(id) {
  const li = el("li", "item");
  li.tabIndex = 0;
  const r = { li, id, kind: icon("file"), name: el("div", "name"), meta: el("div", "meta"), track: el("div", "track") };
  r.kind.classList.add("kind");
  const text = el("div");
  text.append(r.name, r.meta);
  const acts = el("div", "acts");
  const button = (name, label, run) => {
    const b = el("button");
    b.append(icon(name));
    b.title = label;
    b.setAttribute("aria-label", label);
    b.onclick = run;
    acts.append(b);
    return b;
  };
  r.toggle = button("pause", "Anhalten", () => toggle(r.it));
  button("folder", "Im Ordner zeigen", () => call("reveal", { id }));
  button("x", "Entfernen", () => askRemove(r.it));
  li.append(r.kind, text, acts, r.track);
  li.ondblclick = (e) => { if (!e.target.closest("button")) primary(r.it); };
  li.oncontextmenu = (e) => { e.preventDefault(); openMenu(r.it, e.clientX, e.clientY); };
  li.onkeydown = (e) => {
    if (e.target !== li) return;
    if (e.key === "Enter") primary(r.it);
    else if (e.key === " ") { e.preventDefault(); toggle(r.it); }
    else if (e.key === "Delete") askRemove(r.it);
    else if (e.key === "ArrowDown") li.nextElementSibling?.focus();
    else if (e.key === "ArrowUp") li.previousElementSibling?.focus();
    else if (e.key === "ContextMenu") { const b = li.getBoundingClientRect(); openMenu(r.it, b.left + 60, b.top + 30); }
  };
  return r;
}

const primary = (it) => (it.status === "done" ? call("open_file", { id: it.id }) : toggle(it));

function toggle(it) {
  if (it.status === "done") return call("open_file", { id: it.id });
  return call(it.status === "running" || it.status === "queued" ? "pause" : "resume", { id: it.id });
}

function metaParts(it) {
  const of = it.total ? `${size(it.downloaded)} von ${size(it.total)}` : size(it.downloaded);
  const pct = it.total ? `${n0.format(Math.floor((it.downloaded / it.total) * 100))} %` : null;
  switch (it.status) {
    case "running": {
      if (it.phase) return [[it.phase], ...(it.downloaded ? [[of]] : [])];
      const who = it.kind === "torrent"
        ? `${it.connections} Teilnehmer`
        : `${it.connections} ${it.connections === 1 ? "Verbindung" : "Verbindungen"}`;
      return [
        [`${size(it.speed)}/s`, "speed"], [of], pct && [pct],
        it.eta != null && [`noch ${duration(it.eta)}`], [who],
        it.upSpeed > 0 && [`Upload ${size(it.upSpeed)}/s`],
      ];
    }
    case "queued": return [["Wartet"], it.downloaded > 0 && [of]];
    case "paused": return [["Angehalten"], [of], pct && [pct]];
    case "error": return [[it.error ?? "Fehler", "bad"], it.downloaded > 0 && [of]];
    default: return [["Fertig", "good"], [size(it.total ?? it.downloaded)], [new Date((it.finished ?? it.added) * 1000).toLocaleString("de-DE", { dateStyle: "medium", timeStyle: "short" })]];
  }
}

function setIcon(svg, name) {
  svg.firstChild.setAttribute("href", `#i-${name}`);
}

function updateRow(r, it) {
  r.it = it;
  r.li.dataset.status = it.status;
  if (r.name.textContent !== it.name) { r.name.textContent = it.name; r.name.title = it.name; }
  setIcon(r.kind, category(it));

  const [ico, label] = it.status === "done" ? ["open", "Öffnen"]
    : it.status === "error" ? ["retry", "Erneut versuchen"]
    : it.status === "paused" ? ["play", "Fortsetzen"] : ["pause", "Anhalten"];
  if (r.toggle.title !== label) {
    setIcon(r.toggle.firstChild, ico);
    r.toggle.title = label;
    r.toggle.setAttribute("aria-label", label);
  }

  const parts = metaParts(it).filter(Boolean);
  while (r.meta.children.length > parts.length) r.meta.lastChild.remove();
  parts.forEach(([text, cls = ""], i) => {
    const s = r.meta.children[i] ?? r.meta.appendChild(el("span"));
    if (s.textContent !== text) s.textContent = text;
    if (s.className !== cls) s.className = cls;
  });

  r.track.hidden = it.status === "done";
  r.track.classList.toggle("busy", it.status === "running" && (!it.total || (it.downloaded === 0 && !!it.phase)));
  const spans = it.kind === "http" && it.done.length ? it.done : it.total ? [[0, it.downloaded / it.total]] : [];
  while (r.track.children.length > spans.length) r.track.lastChild.remove();
  spans.forEach(([a, b], i) => {
    const s = r.track.children[i] ?? r.track.appendChild(el("i"));
    s.style.left = `${a * 100}%`;
    s.style.width = `${(b - a) * 100}%`;
  });
}

function render() {
  const q = $("search").value.trim().toLowerCase();
  const shown = snap.items.filter((i) => filter.test(i) && (!q || i.name.toLowerCase().includes(q) || i.url.toLowerCase().includes(q)));

  for (const f of FILTERS) {
    if (f.group) continue;
    f.count.textContent = snap.items.filter(f.test).length || "";
    f.button.setAttribute("aria-current", f === filter);
  }

  const keep = new Set(shown.map((i) => i.id));
  for (const [id, r] of rows) if (!keep.has(id)) { r.li.remove(); rows.delete(id); }
  let prev = null;
  for (const it of shown) {
    let r = rows.get(it.id);
    if (!r) rows.set(it.id, (r = makeRow(it.id)));
    updateRow(r, it);
    const want = prev ? prev.nextSibling : $("list").firstChild;
    if (r.li !== want) $("list").insertBefore(r.li, want);
    prev = r.li;
  }

  $("list").hidden = !shown.length;
  $("empty").hidden = !!shown.length;
  if (!shown.length) {
    const none = !snap.items.length;
    $("empty-title").textContent = none ? "Noch keine Downloads" : "Hier ist nichts";
    $("empty-text").textContent = none
      ? "Füge mit Strg+V einen Link ein, ziehe eine Torrent-Datei ins Fenster oder verbinde deinen Browser."
      : q ? `Kein Download passt zu „${$("search").value.trim()}“.` : `In „${filter.label}“ gibt es gerade keine Downloads.`;
  }

  $("foot-speed").textContent = `Download ${size(snap.speed)}/s` + (snap.upSpeed ? `, Upload ${size(snap.upSpeed)}/s` : "");
  $("foot-active").textContent = snap.active ? `${snap.active} aktiv` : "Nichts aktiv";
  $("pause-all").disabled = !snap.items.some((i) => i.status === "running" || i.status === "queued");
  $("resume-all").disabled = !snap.items.some((i) => i.status === "paused" || i.status === "error");
  $("clear-done").disabled = !snap.items.some((i) => i.status === "done");
}

function receive(next) {
  const before = new Map(snap.items.map((i) => [i.id, i.status]));
  for (const i of next.items) {
    if (i.status === "done" && before.has(i.id) && before.get(i.id) !== "done") toast(`Fertig: ${i.name}`);
  }
  snap = next;
  render();
}

// ---- Kontextmenü ----

function openMenu(it, x, y) {
  const m = $("menu");
  const entries = [
    it.status === "done" ? ["Öffnen", () => primary(it)]
      : it.status === "running" || it.status === "queued" ? ["Anhalten", () => toggle(it)] : ["Fortsetzen", () => toggle(it)],
    ["Im Ordner zeigen", () => call("reveal", { id: it.id })],
    it.url && ["Link kopieren", () => navigator.clipboard.writeText(it.url).then(() => toast("Link kopiert"))],
    it.kind === "http" && ["Neu herunterladen", () => call("restart", { id: it.id })],
    ["Entfernen …", () => askRemove(it)],
  ].filter(Boolean);
  m.replaceChildren(...entries.map(([label, run]) => {
    const b = el("button", "", label);
    b.setAttribute("role", "menuitem");
    b.onclick = () => { closeMenu(); run(); };
    return b;
  }));
  m.hidden = false;
  m.style.left = `${Math.min(x, innerWidth - m.offsetWidth - 8)}px`;
  m.style.top = `${Math.min(y, innerHeight - m.offsetHeight - 8)}px`;
  m.firstChild.focus();
}
const closeMenu = () => { $("menu").hidden = true; };
addEventListener("pointerdown", (e) => { if (!e.target.closest("#menu")) closeMenu(); });
addEventListener("blur", closeMenu);
$("menu").onkeydown = (e) => {
  const cur = document.activeElement;
  if (e.key === "Escape") closeMenu();
  else if (e.key === "ArrowDown") (cur.nextElementSibling ?? $("menu").firstChild).focus();
  else if (e.key === "ArrowUp") (cur.previousElementSibling ?? $("menu").lastChild).focus();
};
addEventListener("contextmenu", (e) => { if (!e.target.closest("input, textarea")) e.preventDefault(); });

// ---- Dialoge ----

document.querySelectorAll("[data-close]").forEach((b) => { b.onclick = () => b.closest("dialog").close(); });

function showError(id, text) {
  $(id).textContent = text ?? "";
  $(id).hidden = !text;
}

const isLink = (s) => /^(https?:\/\/|magnet:\?)\S+$/i.test(s);
const linksIn = (text) => [...new Set(text.split(/\s+/).filter(isLink))];

function openAdd(text = "") {
  $("add-urls").value = text;
  $("add-dir").value = settings.dir;
  showError("add-error");
  if (!$("dlg-add").open) $("dlg-add").showModal();
  $("add-urls").focus();
}
$("new").onclick = () => openAdd();
$("add-pick").onclick = async () => {
  const d = await call("pick_folder", { start: $("add-dir").value });
  if (d) $("add-dir").value = d;
};
$("add-ok").onclick = async (e) => {
  e.preventDefault();
  const lines = $("add-urls").value.split("\n").map((l) => l.trim()).filter(Boolean);
  if (!lines.length) return showError("add-error", "Bitte mindestens einen Link eingeben.");
  const failed = [];
  let reason = "";
  for (const url of lines) {
    try {
      await invoke("add", { request: { url, dir: $("add-dir").value.trim() || null } });
    } catch (err) {
      failed.push(url);
      reason = String(err);
    }
  }
  if (!failed.length) return $("dlg-add").close();
  $("add-urls").value = failed.join("\n");
  showError("add-error", `Nicht hinzugefügt: ${reason}`);
};
$("add-torrent").onclick = async () => {
  const paths = await call("pick_torrent");
  if (paths?.length) {
    await call("add_torrent_files", { paths, dir: $("add-dir").value.trim() || null });
    $("dlg-add").close();
  }
};

let removing = null;
function askRemove(it) {
  removing = it;
  const done = it.status === "done";
  $("rm-text").textContent = done
    ? `„${it.name}“ wird aus der Liste entfernt.`
    : `„${it.name}“ ist noch nicht fertig. Die bisher geladenen Daten werden gelöscht.`;
  $("rm-file-row").hidden = !done;
  $("rm-file").checked = false;
  $("dlg-remove").showModal();
  $("rm-ok").focus();
}
$("rm-ok").onclick = () => call("remove", { id: removing.id, deleteFiles: $("rm-file").checked });

// ---- Aussehen und Einstellungen ----

const systemDark = matchMedia("(prefers-color-scheme: dark)");

function applyLook(s) {
  const root = document.documentElement;
  root.dataset.theme = s.theme === "system" ? (systemDark.matches ? "dark" : "light") : s.theme;
  root.style.setProperty("--glass", s.glassStrength / 100);
  root.style.setProperty("--accent", s.accent);
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(s.accent.slice(i, i + 2), 16));
  root.style.setProperty("--on-accent", 0.299 * r + 0.587 * g + 0.114 * b > 140 ? "#0b1620" : "#ffffff");
}
systemDark.onchange = () => applyLook(settings);

function useSettings(s) {
  settings = s;
  applyLook(s);
  $("foot-limit").textContent = s.speedLimit ? `Limit ${size(s.speedLimit)}/s` : "Kein Tempolimit";
}

const MB = 1048576;
const theme = () => document.querySelector("[name=theme]:checked").value;

function openSettings(focus) {
  const s = settings;
  document.querySelector(`[name=theme][value=${s.theme}]`).checked = true;
  $("s-glass").value = s.glassStrength;
  $("s-accent").value = s.accent;
  $("s-dir").value = s.dir;
  $("s-active").value = s.maxActive;
  $("s-conns").value = s.connections;
  $("s-limit").value = +(s.speedLimit / MB).toFixed(2);
  $("s-up").value = +(s.uploadLimit / MB).toFixed(2);
  $("s-show").checked = s.showOnBrowserAdd;
  $("glass-row").hidden = s.theme !== "glass";
  showError("s-error");
  $("dlg-settings").showModal();
  if (focus) { $(focus).focus(); $(focus).select(); }
}
$("open-settings").onclick = () => openSettings();
$("foot-limit").onclick = () => openSettings("s-limit");

// Aussehen sofort zeigen; Abbrechen stellt den alten Stand wieder her.
let before = null;
async function preview() {
  before ??= settings;
  const look = { theme: theme(), glassStrength: +$("s-glass").value, accent: $("s-accent").value };
  $("glass-row").hidden = look.theme !== "glass";
  const switched = look.theme !== settings.theme;
  settings = { ...settings, ...look };
  applyLook(settings);
  if (switched) await call("set_settings", { settings });
}
$("themes").onchange = preview;
$("s-glass").oninput = preview;
$("s-accent").oninput = preview;
$("s-cancel").onclick = () => $("dlg-settings").close();
$("dlg-settings").onclose = async () => {
  if (!before) return;
  const old = before;
  before = null;
  const s = await call("set_settings", { settings: old });
  if (s) useSettings(s);
};
$("s-pick").onclick = async () => {
  const d = await call("pick_folder", { start: $("s-dir").value });
  if (d) $("s-dir").value = d;
};
$("s-ok").onclick = async (e) => {
  e.preventDefault();
  const num = (id) => Math.max(0, Number($(id).value) || 0);
  try {
    const s = await invoke("set_settings", {
      settings: {
        ...settings,
        dir: $("s-dir").value.trim(),
        maxActive: Math.round(num("s-active")),
        connections: Math.round(num("s-conns")),
        speedLimit: Math.round(num("s-limit") * MB),
        uploadLimit: Math.round(num("s-up") * MB),
        showOnBrowserAdd: $("s-show").checked,
      },
    });
    before = null;
    useSettings(s);
    $("dlg-settings").close();
  } catch (err) {
    showError("s-error", String(err));
  }
};

// ---- Browser-Erweiterung ----

async function checkExtension() {
  const { seen: on, path } = await invoke("extension_info");
  $("ext-path").value = path;
  $("ext").classList.toggle("on", on);
  $("ext-text").textContent = on ? "Browser verbunden" : "Browser verbinden";
}
$("ext").onclick = () => $("dlg-ext").showModal();
$("ext-open").onclick = () => call("open_extension_folder");

// ---- Fenster, Tasten, Ablegen ----

$("w-min").onclick = () => win.minimize();
$("w-max").onclick = () => win.toggleMaximize();
$("w-close").onclick = () => win.close();
$("pause-all").onclick = () => call("pause_all");
$("resume-all").onclick = () => call("resume_all");
$("clear-done").onclick = () => call("clear_done");
$("search").oninput = render;

addEventListener("paste", (e) => {
  if (e.target.closest("input, textarea") || document.querySelector("dialog[open]")) return;
  const links = linksIn(e.clipboardData.getData("text"));
  if (links.length) openAdd(links.join("\n"));
  else toast("In der Zwischenablage ist kein Link");
});
addEventListener("keydown", (e) => {
  if (e.ctrlKey && e.key === "n") { e.preventDefault(); if (!document.querySelector("dialog[open]")) openAdd(); }
  if (e.ctrlKey && e.key === "f") { e.preventDefault(); $("search").focus(); }
  // Neu laden würde nur die Oberfläche flackern lassen.
  if (e.key === "F5" || (e.ctrlKey && e.key === "r")) e.preventDefault();
});

listen("tauri://drag-enter", () => { $("drop").hidden = false; });
listen("tauri://drag-leave", () => { $("drop").hidden = true; });
listen("tauri://drag-drop", ({ payload }) => {
  $("drop").hidden = true;
  const paths = payload.paths.filter((p) => p.toLowerCase().endsWith(".torrent"));
  if (paths.length) call("add_torrent_files", { paths, dir: null });
  else toast("Nur Torrent-Dateien lassen sich hier ablegen", true);
});

(async () => {
  useSettings(await invoke("get_settings"));
  await listen("snapshot", (e) => receive(e.payload));
  receive(await invoke("snapshot"));
  checkExtension();
  setInterval(checkExtension, 3000);
})();
