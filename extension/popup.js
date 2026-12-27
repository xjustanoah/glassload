"use strict";
const HOST = "app.glassload.host";
const $ = (id) => document.getElementById(id);
const save = (v) => chrome.storage.local.set(v);

const view = { state: "checking", problem: null, host: null };

async function render() {
  const { code, t } = await loadTexts();
  document.documentElement.lang = code;
  for (const e of document.querySelectorAll("[data-t]")) e.textContent = t(e.dataset.t);
  $("state").textContent = t(view.state);
  $("problem").hidden = !view.problem;
  if (view.problem) $("problem").textContent = t("problem", { reason: view.problem });
  $("site-row").hidden = !view.host;
  if (view.host) {
    const name = document.createElement("b");
    name.textContent = view.host;
    const [before, after] = t("leaveSite", { host: "\n" }).split("\n");
    $("site-text").replaceChildren(before, name, after);
  }
}

(async () => {
  const s = await chrome.storage.local.get({ enabled: true, minSizeMb: 1, skipSites: [] });
  $("enabled").checked = s.enabled;
  $("enabled").onchange = () => save({ enabled: $("enabled").checked });
  $("min").value = s.minSizeMb;
  $("min").onchange = () => save({ minSizeMb: Math.max(0, Number($("min").value) || 0) });

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (/^https?:/.test(tab?.url ?? "")) {
    const host = new URL(tab.url).hostname.replace(/^www\./, "");
    view.host = host;
    $("site").checked = s.skipSites.includes(host);
    $("site").onchange = async () => {
      const { skipSites } = await chrome.storage.local.get({ skipSites: [] });
      const rest = skipSites.filter((h) => h !== host);
      save({ skipSites: $("site").checked ? [...rest, host] : rest });
    };
  }

  const { problem } = await chrome.storage.session.get("problem");
  if (problem) {
    view.problem = problem;
    chrome.storage.session.remove("problem");
    chrome.action.setBadgeText({ text: "" });
  }
  await render();

  try {
    const r = await chrome.runtime.sendNativeMessage(HOST, { cmd: "ping" });
    await rememberLanguage(r);
    view.state = r.error ? "idle" : "running";
  } catch {
    view.state = "offline";
  }
  await render();
})();

$("open").onclick = async () => {
  await chrome.runtime.sendNativeMessage(HOST, { cmd: "show" }).catch(() => {});
  close();
};
