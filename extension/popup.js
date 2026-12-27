"use strict";
const HOST = "app.glassload.host";
const $ = (id) => document.getElementById(id);
const save = (v) => chrome.storage.local.set(v);

(async () => {
  const s = await chrome.storage.local.get({ enabled: true, minSizeMb: 1, skipSites: [] });
  $("enabled").checked = s.enabled;
  $("enabled").onchange = () => save({ enabled: $("enabled").checked });
  $("min").value = s.minSizeMb;
  $("min").onchange = () => save({ minSizeMb: Math.max(0, Number($("min").value) || 0) });

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (/^https?:/.test(tab?.url ?? "")) {
    const host = new URL(tab.url).hostname.replace(/^www\./, "");
    $("host").textContent = host;
    $("site").checked = s.skipSites.includes(host);
    $("site-row").hidden = false;
    $("site").onchange = async () => {
      const { skipSites } = await chrome.storage.local.get({ skipSites: [] });
      const rest = skipSites.filter((h) => h !== host);
      save({ skipSites: $("site").checked ? [...rest, host] : rest });
    };
  }

  const { problem } = await chrome.storage.session.get("problem");
  if (problem) {
    $("problem").textContent = `Zuletzt hat der Browser selbst geladen: ${problem}`;
    $("problem").hidden = false;
    chrome.storage.session.remove("problem");
    chrome.action.setBadgeText({ text: "" });
  }

  try {
    const r = await chrome.runtime.sendNativeMessage(HOST, { cmd: "ping" });
    $("state").textContent = r.error ? "Verbunden. Die App startet beim nächsten Download." : "Verbunden, App läuft.";
  } catch {
    $("state").textContent = "Keine Verbindung. Starte GlassLoad einmal von Hand.";
  }
})();

$("open").onclick = async () => {
  await chrome.runtime.sendNativeMessage(HOST, { cmd: "show" }).catch(() => {});
  close();
};
