"use strict";
const HOST = "app.glassload.host";
const DEFAULTS = { enabled: true, minSizeMb: 1, skipSites: [] };

const settings = () => chrome.storage.local.get(DEFAULTS);

/** Schickt eine Anfrage an die App. Startet sie bei Bedarf und wirft bei Ablehnung. */
async function send(message) {
  const reply = await chrome.runtime.sendNativeMessage(HOST, message);
  if (!reply?.ok) throw new Error(reply?.error || "Keine Antwort von GlassLoad");
  return reply;
}

async function cookiesFor(url) {
  if (!/^https?:/.test(url)) return null;
  const list = await chrome.cookies.getAll({ url });
  return list.length ? list.map((c) => `${c.name}=${c.value}`).join("; ") : null;
}

async function add(url, extra = {}) {
  await send({ cmd: "add", url, cookies: await cookiesFor(url), userAgent: navigator.userAgent, ...extra });
}

function hostOf(url) {
  try {
    return new URL(url).hostname;
  } catch {
    return "";
  }
}

const skipped = (host, sites) => sites.some((s) => host === s || host.endsWith(`.${s}`));

/** true, wenn die App den Download übernommen hat. */
async function handOver(item) {
  const s = await settings();
  const url = item.finalUrl || item.url;
  if (!s.enabled || item.incognito || item.byExtensionId || !/^https?:/.test(url)) return false;
  if (item.totalBytes > 0 && item.totalBytes < s.minSizeMb * 1048576 && !/\.torrent$/i.test(item.filename)) return false;
  if ([url, item.referrer].some((u) => skipped(hostOf(u), s.skipSites))) return false;
  await add(url, {
    name: item.filename.split(/[\\/]/).pop() || null,
    referrer: item.referrer || null,
    mime: item.mime || null,
    size: item.totalBytes > 0 ? item.totalBytes : null,
  });
  return true;
}

// Der Browser wartet hier auf den Dateinamen. Erst wenn die App bestätigt hat, dass sie
// die Datei wirklich laden kann, wird sein eigener Download abgebrochen.
chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
  handOver(item)
    .then(async (taken) => {
      setProblem(null);
      if (!taken) return suggest();
      await chrome.downloads.cancel(item.id);
      await chrome.downloads.erase({ id: item.id });
    })
    .catch((e) => {
      setProblem(e);
      suggest();
    });
  return true;
});

/** Zeigt am Symbol, dass der Browser selbst laden musste; den Grund nennt das Popup. */
function setProblem(e) {
  chrome.storage.session.set({ problem: e ? String(e.message || e) : null });
  chrome.action.setBadgeText({ text: e ? "!" : "" });
  chrome.action.setBadgeBackgroundColor({ color: "#c93c3c" });
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({ id: "link", title: "Link mit GlassLoad herunterladen", contexts: ["link"] });
    chrome.contextMenus.create({ id: "media", title: "Mit GlassLoad herunterladen", contexts: ["image", "video", "audio"] });
  });
  ping();
});
chrome.runtime.onStartup.addListener(ping);

function ping() {
  send({ cmd: "ping" }).catch(() => {});
}

chrome.contextMenus.onClicked.addListener(async (info) => {
  const url = info.menuItemId === "link" ? info.linkUrl : info.srcUrl;
  try {
    await add(url, { referrer: info.frameUrl || info.pageUrl || null });
    setProblem(null);
  } catch (e) {
    setProblem(e);
    if (/^https?:/.test(url)) chrome.downloads.download({ url });
  }
});

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id || msg?.type !== "magnet" || !String(msg.url).startsWith("magnet:?")) return;
  add(msg.url).then(
    () => { setProblem(null); reply(true); },
    (e) => { setProblem(e); reply(false); },
  );
  return true;
});
