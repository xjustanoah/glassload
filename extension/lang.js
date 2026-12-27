"use strict";
// Die Erweiterung spricht dieselbe Sprache wie die App. Die nennt sie in jeder Antwort;
// bis zur ersten Antwort gilt die Sprache des Browsers.
async function loadTexts() {
  const { lang } = await chrome.storage.local.get("lang");
  const code = lang ?? (chrome.i18n.getUILanguage().startsWith("de") ? "de" : "en");
  const messages = await (await fetch(chrome.runtime.getURL(`_locales/${code}/messages.json`))).json();
  const t = (key, vars = {}) => messages[key].message.replace(/\{(\w+)\}/g, (_, k) => vars[k]);
  return { code, t };
}

/** Merkt sich die Sprache der App. */
async function rememberLanguage(reply) {
  if (!["de", "en"].includes(reply?.lang)) return;
  const { lang } = await chrome.storage.local.get("lang");
  if (lang !== reply.lang) await chrome.storage.local.set({ lang: reply.lang });
}
