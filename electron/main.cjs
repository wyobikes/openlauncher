// Open Launcher, Electron edition.
//
// - Starts the Open Launcher core (the same Rust program as the Tauri edition) in bridge
//   mode: no window of its own; the interface talks to it over a local WebSocket.
// - Shows the same React interface in this window.
// - Provides the browser *inside* the window: real Chromium tabs (WebContentsView) with a
//   persistent profile, native popups, downloads handed to the launcher's fast downloader,
//   magnet links, a context menu, and Ghostery's ad blocker running uBlock Origin's and
//   EasyList's filter lists (network blocking, element hiding and scriptlets).

const { app, BrowserWindow, WebContentsView, Menu, ipcMain, dialog, shell, session, protocol, net, clipboard } = require("electron");
const path = require("node:path");
const fs = require("node:fs");
const os = require("node:os");
const crypto = require("node:crypto");
const { spawn } = require("node:child_process");
const { pathToFileURL } = require("node:url");

const BASE = path.join(os.homedir(), ".openlauncher");
const BROWSER_DOWNLOADS = path.join(BASE, "downloads", "browser");
const STATE_FILE = path.join(BASE, "electron-browser.json");
const PARTITION = "persist:openlauncher-browser";

app.setName("Open Launcher");
protocol.registerSchemesAsPrivileged([{ scheme: "ol-file", privileges: { standard: true, secure: true, supportFetchAPI: true } }]);

let mainWindow = null;
let core = null;
let bridge = { port: 0, token: "" };
let coreSocket = null;
let coreReady = null;
let coreNextId = 1;
const corePending = new Map();

// ---------------------------------------------------------------------------
// The core process
// ---------------------------------------------------------------------------

function coreBinary() {
  const candidates = [
    path.join(process.resourcesPath || "", "core", "open-launcher"),
    path.join(__dirname, "..", "src-tauri", "target", "release", "open-launcher"),
    path.join(__dirname, "..", "src-tauri", "target", "debug", "open-launcher"),
  ];
  return candidates.find((p) => fs.existsSync(p));
}

function startCore() {
  return new Promise((resolve, reject) => {
    const binary = coreBinary();
    if (!binary) return reject(new Error("The Open Launcher core program is missing."));
    bridge = { port: 0, token: crypto.randomBytes(32).toString("hex") };
    // Pick a free port.
    const srv = require("node:net").createServer();
    srv.listen(0, "127.0.0.1", () => {
      bridge.port = srv.address().port;
      srv.close(() => {
        fs.mkdirSync(path.join(BASE, "logs"), { recursive: true });
        const log = fs.createWriteStream(path.join(BASE, "logs", "core.log"));
        core = spawn(binary, [], {
          env: { ...process.env, OPEN_LAUNCHER_BRIDGE: `${bridge.port}:${bridge.token}` },
          stdio: ["pipe", "pipe", "pipe"],
        });
        let resolved = false;
        core.stdout.on("data", (d) => {
          log.write(d);
          if (!resolved && String(d).includes("OPEN_LAUNCHER_BRIDGE_READY")) {
            resolved = true;
            resolve();
          }
        });
        core.stderr.on("data", (d) => {
          log.write(d);
          if (!resolved && String(d).includes("OPEN_LAUNCHER_ALREADY_RUNNING")) {
            resolved = true;
            reject(new Error("Open Launcher is already running (the Tauri or the Electron edition). Close it first."));
          }
        });
        core.on("exit", (code) => {
          if (!resolved) {
            resolved = true;
            reject(new Error(`The launcher core stopped (code ${code}). See ~/.openlauncher/logs/core.log.`));
          } else if (!app.isQuitting) {
            dialog.showErrorBox("Open Launcher", `The launcher core stopped unexpectedly (code ${code}). See ~/.openlauncher/logs/core.log.`);
            app.quit();
          }
        });
        setTimeout(() => {
          if (!resolved) {
            resolved = true;
            reject(new Error("The launcher core didn't start in time."));
          }
        }, 30000);
      });
    });
  });
}

function coreConnect() {
  if (coreReady) return coreReady;
  coreReady = new Promise((resolve) => {
    const ws = new WebSocket(`ws://127.0.0.1:${bridge.port}/?token=${bridge.token}`);
    ws.onopen = () => {
      coreSocket = ws;
      resolve(ws);
    };
    ws.onmessage = (m) => {
      const msg = JSON.parse(String(m.data));
      if (msg.event) return; // the interface listens to events itself
      const p = corePending.get(msg.id);
      if (!p) return;
      corePending.delete(msg.id);
      msg.ok ? p.resolve(msg.result) : p.reject(new Error(msg.error));
    };
    ws.onclose = () => {
      coreSocket = null;
      coreReady = null;
    };
  });
  return coreReady;
}

async function coreCall(cmd, args = {}) {
  const ws = coreSocket || (await coreConnect());
  return new Promise((resolve, reject) => {
    const id = coreNextId++;
    corePending.set(id, { resolve, reject });
    ws.send(JSON.stringify({ id, cmd, args }));
  });
}

/** The same calls the companion extension makes in the Tauri edition. */
function companion(pathName, body) {
  return coreCall("companion_call", { path: pathName, body }).catch(() => null);
}

// ---------------------------------------------------------------------------
// Browser state (allowlist for the ad blocker, last tabs)
// ---------------------------------------------------------------------------

function loadState() {
  try {
    return JSON.parse(fs.readFileSync(STATE_FILE, "utf8"));
  } catch {
    return { adblockAllow: [] };
  }
}
const browserState = loadState();
function saveState() {
  try {
    fs.writeFileSync(STATE_FILE, JSON.stringify(browserState, null, 2));
  } catch {}
}

// ---------------------------------------------------------------------------
// Ad blocking (Ghostery's engine with uBlock Origin + EasyList lists)
// ---------------------------------------------------------------------------

let blocker = null;
let adblockStatus = { state: "loading", message: "Loading filter lists…" };

async function startAdblock(browserSession) {
  try {
    const { ElectronBlocker } = require("@ghostery/adblocker-electron");
    const cache = path.join(BASE, "adblock", "ghostery-engine.bin");
    fs.mkdirSync(path.dirname(cache), { recursive: true });
    // Refresh the cached engine every 4 days.
    try {
      if (Date.now() - fs.statSync(cache).mtimeMs > 4 * 24 * 3600 * 1000) fs.unlinkSync(cache);
    } catch {}
    blocker = await ElectronBlocker.fromPrebuiltFull(fetch, {
      path: cache,
      read: fs.promises.readFile,
      write: fs.promises.writeFile,
    });
    for (const host of browserState.adblockAllow) blocker.updateFromDiff({ added: [allowFilter(host)] });
    blocker.enableBlockingInSession(browserSession);
    adblockStatus = { state: "ready", message: null };
  } catch (e) {
    adblockStatus = { state: "error", message: `Ad blocking couldn't start: ${e.message}` };
  }
  sendTabs();
}

const allowFilter = (host) => `@@||${host}^$document`;

function toggleAllow(host) {
  if (!host) return false;
  const allowed = browserState.adblockAllow.includes(host);
  if (allowed) {
    browserState.adblockAllow = browserState.adblockAllow.filter((h) => h !== host);
    blocker?.updateFromDiff({ removed: [allowFilter(host)] });
  } else {
    browserState.adblockAllow.push(host);
    blocker?.updateFromDiff({ added: [allowFilter(host)] });
  }
  saveState();
  return !allowed;
}

// ---------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------

const tabs = new Map(); // id -> { view, id }
let activeTab = null;
let nextTabId = 1;
let browserRect = { x: 0, y: 0, width: 1, height: 1 };
let browserVisible = false;
let fullscreenTab = null;
let browserSession = null;

function hostOf(url) {
  try {
    return new URL(url).hostname;
  } catch {
    return "";
  }
}

function tabInfo(tab) {
  const wc = tab.view.webContents;
  const url = wc.getURL();
  return {
    id: tab.id,
    url,
    title: wc.getTitle() || hostOf(url) || "New tab",
    loading: wc.isLoading(),
    canGoBack: wc.navigationHistory.canGoBack(),
    canGoForward: wc.navigationHistory.canGoForward(),
    adblock: !browserState.adblockAllow.includes(hostOf(url)),
  };
}

let sendQueued = false;
function sendTabs() {
  if (sendQueued) return;
  sendQueued = true;
  setImmediate(() => {
    sendQueued = false;
    if (!mainWindow || mainWindow.isDestroyed()) return;
    mainWindow.webContents.send("browser:tabs", {
      tabs: [...tabs.values()].map(tabInfo),
      active: activeTab,
      adblock: adblockStatus,
    });
  });
}

function layout() {
  for (const tab of tabs.values()) {
    const show = browserVisible && tab.id === activeTab;
    tab.view.setVisible(show);
    if (show) {
      if (fullscreenTab === tab.id) {
        const [w, h] = mainWindow.getContentSize();
        tab.view.setBounds({ x: 0, y: 0, width: w, height: h });
      } else {
        tab.view.setBounds(browserRect);
      }
    }
  }
}

function normalize(input) {
  const s = (input || "").trim();
  if (/^(https?|about|file):/i.test(s)) return s;
  if (!s.includes(" ") && s.includes(".")) return `https://${s}`;
  return `https://duckduckgo.com/?q=${encodeURIComponent(s)}`;
}

function sendMagnet(url) {
  if (url.startsWith("magnet:?") && url.length < 8192) companion("/magnet", { url });
}

/** Wire up a tab's webContents (both new tabs and popups the page opened). */
function registerTab(view, { select = true } = {}) {
  const id = `tab-${nextTabId++}`;
  const tab = { id, view };
  tabs.set(id, tab);
  mainWindow.contentView.addChildView(view);
  const wc = view.webContents;

  wc.setWindowOpenHandler(({ url }) => {
    if (url.startsWith("magnet:")) {
      sendMagnet(url);
      return { action: "deny" };
    }
    // Let Chromium create the popup itself (keeps form data, Referer and window.opener),
    // and show it as a tab.
    return {
      action: "allow",
      createWindow: (options) => {
        const popup = new WebContentsView({ webContents: options.webContents, webPreferences: options.webPreferences });
        registerTab(popup);
        return popup.webContents;
      },
    };
  });
  const onNavigate = (event) => {
    if (event.url.startsWith("magnet:")) {
      event.preventDefault();
      sendMagnet(event.url);
    } else if (!/^(https?|about|blob|data):/i.test(event.url)) {
      event.preventDefault();
    }
  };
  wc.on("will-navigate", onNavigate);
  wc.on("will-frame-navigate", onNavigate);
  for (const ev of ["did-start-loading", "did-stop-loading", "page-title-updated", "did-navigate", "did-navigate-in-page"]) {
    wc.on(ev, sendTabs);
  }
  wc.on("enter-html-full-screen", () => {
    fullscreenTab = id;
    layout();
  });
  wc.on("leave-html-full-screen", () => {
    fullscreenTab = null;
    layout();
  });
  wc.on("destroyed", () => closeTab(id, false));
  wc.on("context-menu", (_e, params) => showContextMenu(wc, params));
  wc.on("before-input-event", (event, input) => {
    if (input.type !== "keyDown") return;
    const ctrl = input.control || input.meta;
    if (ctrl && input.key.toLowerCase() === "t") {
      newTab();
      event.preventDefault();
    } else if (ctrl && input.key.toLowerCase() === "w") {
      closeTab(id);
      event.preventDefault();
    } else if ((ctrl && input.key.toLowerCase() === "r") || input.key === "F5") {
      wc.reload();
      event.preventDefault();
    } else if (input.alt && input.key === "ArrowLeft") {
      wc.navigationHistory.goBack();
    } else if (input.alt && input.key === "ArrowRight") {
      wc.navigationHistory.goForward();
    } else if (ctrl && input.key.toLowerCase() === "l") {
      mainWindow.webContents.focus();
      mainWindow.webContents.send("browser:focus-address");
      event.preventDefault();
    }
  });
  if (select) activeTab = id;
  layout();
  sendTabs();
  return id;
}

function newTab(url) {
  const home = currentSettings?.browserHome || "https://duckduckgo.com/";
  const view = new WebContentsView({
    webPreferences: { session: browserSession, sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  const id = registerTab(view);
  view.webContents.loadURL(normalize(url || home));
  return id;
}

function closeTab(id, destroy = true) {
  const tab = tabs.get(id);
  if (!tab) return;
  tabs.delete(id);
  try {
    mainWindow?.contentView.removeChildView(tab.view);
  } catch {}
  if (destroy && !tab.view.webContents.isDestroyed()) tab.view.webContents.close();
  if (activeTab === id) activeTab = [...tabs.keys()].pop() || null;
  if (fullscreenTab === id) fullscreenTab = null;
  if (tabs.size === 0 && browserVisible && destroy) newTab();
  layout();
  sendTabs();
}

function activeWebContents() {
  return tabs.get(activeTab)?.view.webContents;
}

function showContextMenu(wc, params) {
  const items = [];
  if (params.linkURL) {
    items.push(
      { label: "Open link in new tab", click: () => newTab(params.linkURL) },
      { label: "Copy link address", click: () => clipboard.writeText(params.linkURL) },
      {
        label: "Send link to Open Launcher",
        click: () => companion("/link", { url: params.linkURL, referrer: wc.getURL() }),
      },
      { type: "separator" },
    );
  }
  if (params.isEditable) {
    items.push({ role: "cut" }, { role: "copy" }, { role: "paste" }, { role: "selectAll" }, { type: "separator" });
  } else if (params.selectionText) {
    items.push({ role: "copy" }, { type: "separator" });
  }
  if (params.mediaType === "image" && params.srcURL) {
    items.push({ label: "Copy image address", click: () => clipboard.writeText(params.srcURL) }, { type: "separator" });
  }
  items.push(
    { label: "Back", enabled: wc.navigationHistory.canGoBack(), click: () => wc.navigationHistory.goBack() },
    { label: "Forward", enabled: wc.navigationHistory.canGoForward(), click: () => wc.navigationHistory.goForward() },
    { label: "Reload", click: () => wc.reload() },
    { type: "separator" },
    { label: "Send this page to Open Launcher's debrid service", click: () => companion("/debrid", { url: wc.getURL() }) },
  );
  Menu.buildFromTemplate(items).popup({ window: mainWindow });
}

// ---------------------------------------------------------------------------
// Downloads: pause, offer to the launcher's fast downloader, else let Chromium finish
// ---------------------------------------------------------------------------

let nextDownloadId = 1;

function uniquePath(dir, name) {
  const safe = (name || "download").replace(/[\\/:*?"<>|\0]/g, "_");
  let candidate = path.join(dir, safe);
  const ext = path.extname(safe);
  const stem = safe.slice(0, safe.length - ext.length);
  for (let i = 2; fs.existsSync(candidate); i++) candidate = path.join(dir, `${stem} (${i})${ext}`);
  return candidate;
}

function setupDownloads(browserSession) {
  browserSession.on("will-download", (_event, item, wc) => {
    fs.mkdirSync(BROWSER_DOWNLOADS, { recursive: true });
    const savePath = uniquePath(BROWSER_DOWNLOADS, item.getFilename());
    item.setSavePath(savePath); // no "save as" dialog
    item.pause();
    // Listen right away: small files can finish before the launcher has answered.
    let finished = null;
    let tracked = false;
    let lastUpdate = 0;
    const report = (state) =>
      companion("/browser-download/update", {
        downloadId,
        state,
        filename: savePath,
        bytesReceived: item.getReceivedBytes(),
        totalBytes: item.getTotalBytes(),
        error: state === "interrupted" ? item.getState() : "",
      });
    item.on("updated", () => {
      if (!tracked || Date.now() - lastUpdate < 1000) return;
      lastUpdate = Date.now();
      report("in_progress");
    });
    item.once("done", (_e, state) => {
      finished = state === "completed" ? "complete" : "interrupted";
      if (tracked) report(finished);
    });
    const downloadId = nextDownloadId++;
    const url = item.getURLChain().at(-1) || item.getURL();
    const pageUrl = wc && !wc.isDestroyed() ? wc.getURL() : "";

    // A tab that only exists for this download (a popup whose link was the file): close it.
    const owner = [...tabs.values()].find((t) => t.view.webContents === wc);
    if (owner && (!pageUrl || pageUrl === "about:blank" || pageUrl === url) && !wc.navigationHistory.canGoBack()) {
      setTimeout(() => closeTab(owner.id), 500);
    }

    (async () => {
      let action = "resume";
      if (/^(https?|ftp):/i.test(url)) {
        const cookies = await browserSession.cookies.get({ url }).catch(() => []);
        const answer = await companion("/download", {
          url,
          referrer: /^https?:/.test(pageUrl) && pageUrl !== url ? pageUrl : "",
          cookie: cookies.map((c) => `${c.name}=${c.value}`).join("; "),
          userAgent: browserSession.getUserAgent(),
          filename: item.getFilename(),
        });
        action = answer?.action || "resume";
      }
      if (action === "cancel") {
        if (finished) fs.rm(savePath, { force: true }, () => {}); // the launcher has its own copy
        else item.cancel();
        return;
      }
      // The browser keeps it; the launcher extracts the file when it's done.
      await companion("/browser-download/start", { downloadId, url, filename: savePath });
      tracked = true;
      if (finished) report(finished);
      else item.resume();
    })();
  });
}

// ---------------------------------------------------------------------------
// Window and IPC
// ---------------------------------------------------------------------------

let currentSettings = null;

function setupIpc() {
  ipcMain.on("bridge:config", (event) => {
    event.returnValue = { bridge, version: app.getVersion() };
  });
  ipcMain.handle("dialog:open", async (_e, options = {}) => {
    const props = [options.directory ? "openDirectory" : "openFile"];
    if (options.multiple) props.push("multiSelections");
    const result = await dialog.showOpenDialog(mainWindow, {
      properties: props,
      defaultPath: options.defaultPath,
      filters: options.filters,
    });
    if (result.canceled || result.filePaths.length === 0) return null;
    return options.multiple ? result.filePaths : result.filePaths[0];
  });
  ipcMain.handle("dialog:confirm", async (_e, message, options = {}) => {
    const r = await dialog.showMessageBox(mainWindow, {
      type: options.kind === "warning" ? "warning" : "question",
      title: options.title || "Open Launcher",
      message,
      buttons: ["OK", "Cancel"],
      defaultId: 1,
      cancelId: 1,
    });
    return r.response === 0;
  });
  ipcMain.handle("opener:url", (_e, url) => {
    if (/^https?:\/\//i.test(url)) return shell.openExternal(url);
  });

  // Browser
  ipcMain.handle("browser:show", async (_e, rect) => {
    browserRect = rect;
    browserVisible = true;
    if (!currentSettings) currentSettings = await coreCall("get_settings").catch(() => null);
    if (tabs.size === 0) newTab();
    layout();
    sendTabs();
  });
  ipcMain.handle("browser:bounds", (_e, rect) => {
    browserRect = rect;
    layout();
  });
  ipcMain.handle("browser:hide", () => {
    browserVisible = false;
    layout();
  });
  ipcMain.handle("browser:new-tab", (_e, url) => newTab(url));
  ipcMain.handle("browser:close-tab", (_e, id) => closeTab(id));
  ipcMain.handle("browser:select-tab", (_e, id) => {
    if (tabs.has(id)) activeTab = id;
    layout();
    sendTabs();
  });
  ipcMain.handle("browser:navigate", (_e, url) => activeWebContents()?.loadURL(normalize(url)));
  ipcMain.handle("browser:action", (_e, action) => {
    const wc = activeWebContents();
    if (!wc) return;
    if (action === "back") wc.navigationHistory.goBack();
    else if (action === "forward") wc.navigationHistory.goForward();
    else if (action === "reload") wc.reload();
    else if (action === "stop") wc.stop();
  });
  ipcMain.handle("browser:toggle-adblock", () => {
    const wc = activeWebContents();
    if (!wc) return true;
    const blocking = !toggleAllow(hostOf(wc.getURL()));
    wc.reload();
    sendTabs();
    return blocking;
  });
  ipcMain.handle("browser:current-url", () => activeWebContents()?.getURL() || "");
  ipcMain.handle("browser:settings-changed", async () => {
    currentSettings = await coreCall("get_settings").catch(() => currentSettings);
  });
}

function createWindow() {
  mainWindow = new BrowserWindow({
    width: 1280,
    height: 820,
    minWidth: 960,
    minHeight: 620,
    title: "Open Launcher",
    backgroundColor: "#16181d",
    icon: path.join(__dirname, "icon.png"),
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, "preload.cjs"),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
    },
  });
  Menu.setApplicationMenu(null);
  // The interface never navigates away from itself; links open in the system browser.
  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:/.test(url)) shell.openExternal(url);
    return { action: "deny" };
  });
  mainWindow.webContents.on("will-navigate", (e) => e.preventDefault());
  mainWindow.on("resize", layout);
  mainWindow.loadFile(path.join(__dirname, "dist-ui", "index.html"));
}

app.whenReady().then(async () => {
  // Local artwork for the interface (only files inside ~/.openlauncher).
  protocol.handle("ol-file", (request) => {
    const file = decodeURIComponent(new URL(request.url).pathname.slice(1));
    const resolved = path.resolve(file);
    if (!resolved.startsWith(BASE + path.sep)) return new Response("forbidden", { status: 403 });
    return net.fetch(pathToFileURL(resolved).toString());
  });

  try {
    await startCore();
  } catch (e) {
    dialog.showErrorBox("Open Launcher", e.message);
    app.quit();
    return;
  }

  browserSession = session.fromPartition(PARTITION);
  // It's Chromium: report Chromium's own user agent, without the Electron/app tokens.
  const ua = browserSession
    .getUserAgent()
    .replace(/ Electron\/\S+/, "")
    .replace(/ (open-?launcher(-electron)?|Open Launcher)\/\S+/gi, "");
  browserSession.setUserAgent(ua);
  browserSession.setPermissionRequestHandler((_wc, permission, callback) => {
    callback(["fullscreen", "clipboard-sanitized-write", "pointerLock"].includes(permission));
  });
  setupDownloads(browserSession);
  setupIpc();
  createWindow();
  startAdblock(browserSession);

  if (process.env.OPEN_LAUNCHER_SELFTEST) require("./selftest.cjs")({ newTab, tabs, coreCall, mainWindow, browserSession, getBlocker: () => blocker });
});

app.on("before-quit", () => {
  app.isQuitting = true;
  try {
    core?.stdin.end(); // the core exits when its stdin closes
  } catch {}
});

app.on("window-all-closed", () => app.quit());
