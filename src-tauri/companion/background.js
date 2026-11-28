// Open Launcher companion: hands downloads to the launcher's fast downloader (aria2)
// with this site's cookies, Referer and User-Agent. If the launcher can't take a
// download, the browser simply finishes it itself and the launcher picks up the file.
importScripts("config.js"); // defines OPEN_LAUNCHER = { port, token }

const BASE = `http://127.0.0.1:${OPEN_LAUNCHER.port}`;
const handled = new Set();

async function post(path, body, timeoutMs = 30000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(BASE + path, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Open-Launcher-Token": OPEN_LAUNCHER.token },
      body: JSON.stringify(body),
      signal: controller.signal,
    });
    return res.ok ? await res.json() : null;
  } catch (e) {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

function cookieHeader(cookies) {
  return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
}

async function letBrowserDownload(item) {
  // Track the browser's own download so the launcher can extract it when it's done.
  await post("/browser-download/start", { downloadId: item.id, url: item.finalUrl || item.url, filename: item.filename || "" });
  try {
    await chrome.downloads.resume(item.id);
  } catch (e) {}
  // Small files may already have finished before the launcher started tracking them.
  const [now] = await chrome.downloads.search({ id: item.id });
  if (now && now.state !== "in_progress") {
    await post("/browser-download/update", {
      downloadId: now.id,
      state: now.state,
      filename: now.filename || "",
      bytesReceived: now.bytesReceived || 0,
      totalBytes: now.totalBytes || 0,
      error: now.error || "",
    });
  }
}

chrome.downloads.onCreated.addListener(async (item) => {
  if (handled.has(item.id) || item.state !== "in_progress") return;
  handled.add(item.id);
  const url = item.finalUrl || item.url;
  if (!/^(https?|ftp):/i.test(url)) {
    // blob:/data: downloads only exist inside the browser.
    await post("/browser-download/start", { downloadId: item.id, url, filename: item.filename || "" });
    return;
  }
  try {
    await chrome.downloads.pause(item.id);
  } catch (e) {}
  let cookie = "";
  try {
    cookie = cookieHeader(await chrome.cookies.getAll({ url }));
  } catch (e) {}
  const answer = await post("/download", {
    url,
    referrer: item.referrer || "",
    cookie,
    userAgent: navigator.userAgent,
    filename: (item.filename || "").split(/[\\/]/).pop(),
  });
  if (answer && answer.action === "cancel") {
    try {
      await chrome.downloads.cancel(item.id);
      await chrome.downloads.erase({ id: item.id });
    } catch (e) {}
  } else {
    await letBrowserDownload(item);
  }
});

chrome.downloads.onChanged.addListener(async (delta) => {
  if (!delta.state && !delta.filename && !delta.error) return;
  const [item] = await chrome.downloads.search({ id: delta.id });
  if (!item) return;
  await post("/browser-download/update", {
    downloadId: item.id,
    state: item.state,
    filename: item.filename || "",
    bytesReceived: item.bytesReceived || 0,
    totalBytes: item.totalBytes || 0,
    error: item.error || "",
  });
});

chrome.runtime.onMessage.addListener((message) => {
  if (message && message.type === "magnet" && typeof message.url === "string") {
    post("/magnet", { url: message.url });
  }
});

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({ id: "ol-link", title: "Send link to Open Launcher", contexts: ["link"] });
  chrome.contextMenus.create({ id: "ol-debrid", title: "Send this page to Open Launcher's debrid service", contexts: ["page"] });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId === "ol-link" && info.linkUrl) {
    post("/link", { url: info.linkUrl, referrer: info.pageUrl || "" });
  } else if (info.menuItemId === "ol-debrid") {
    post("/debrid", { url: info.pageUrl || (tab && tab.url) || "" });
  }
});
