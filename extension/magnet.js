"use strict";
// Fängt Klicks auf Magnet-Links ab. Nur echte Klicks zählen, damit eine Seite nicht
// von selbst Torrents starten kann.
let enabled = true;
chrome.storage.local.get({ enabled: true }).then((s) => { enabled = s.enabled; });
chrome.storage.onChanged.addListener((c) => { if (c.enabled) enabled = c.enabled.newValue; });

addEventListener("click", (e) => {
  if (!enabled || !e.isTrusted || e.button !== 0) return;
  const link = e.composedPath().find((n) => n instanceof HTMLAnchorElement);
  if (!link?.href.startsWith("magnet:?") || !chrome.runtime?.id) return;
  const url = link.href;
  e.preventDefault();
  e.stopImmediatePropagation();
  chrome.runtime.sendMessage({ type: "magnet", url }).then(
    (ok) => { if (!ok) location.href = url; },
    () => { location.href = url; },
  );
}, true);
