// End-to-end self-test of the Electron edition (run with OPEN_LAUNCHER_SELFTEST=1).
// Uses a local test site; cleans up the downloads and library folders it creates.
const http = require("node:http");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

module.exports = async function selftest({ newTab, tabs, coreCall, mainWindow, browserSession, getBlocker }) {
  const results = [];
  const log = (name, ok, detail = "") => {
    results.push(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
    console.log(results.at(-1));
  };
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const until = async (fn, ms = 20000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const v = await fn();
      if (v) return v;
      await wait(300);
    }
    return null;
  };
  const library = (await coreCall("get_settings")).libraryPath;

  // Test site.
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ol-selftest-"));
  for (const name of ["openlauncher-selftest-fast", "openlauncher-selftest-browser"]) {
    fs.mkdirSync(path.join(tmp, name));
    fs.writeFileSync(path.join(tmp, name, "selftest.txt"), "hello");
    execFileSync("bsdtar", ["-a", "-cf", path.join(tmp, `${name}.zip`), "-C", tmp, name]);
  }
  const seen = [];
  const server = http.createServer((req, res) => {
    seen.push({ url: req.url, referer: req.headers.referer || "", cookie: req.headers.cookie || "", browser: !!req.headers["sec-fetch-mode"], ua: req.headers["user-agent"] || "" });
    const send = (type, body, extra = {}) => {
      res.writeHead(200, { "Content-Type": type, "Set-Cookie": "session=st123; Path=/", ...extra });
      res.end(body);
    };
    if (req.url === "/") return send("text/html", `<title>Self-test</title><a id="pop" href="/second" target="_blank">popup</a> <a id="mag" href="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=openlauncher-selftest">magnet</a>`);
    if (req.url === "/second") return send("text/html", "<title>Second</title>second page");
    if (req.url === "/fast.zip") return send("application/zip", fs.readFileSync(path.join(tmp, "openlauncher-selftest-fast.zip")), { "Content-Disposition": 'attachment; filename="openlauncher-selftest-fast.zip"' });
    if (req.url === "/browser-only.zip") {
      // Like hosts that only serve real browsers: refuse the fast downloader.
      if (!req.headers["sec-fetch-mode"]) {
        res.writeHead(403);
        return res.end("no");
      }
      return send("application/zip", fs.readFileSync(path.join(tmp, "openlauncher-selftest-browser.zip")), { "Content-Disposition": 'attachment; filename="openlauncher-selftest-browser.zip"' });
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const site = `http://127.0.0.1:${server.address().port}`;

  try {
    // 1. Core + interface.
    const info = await coreCall("system_info").catch((e) => ({ error: e.message }));
    log("core answers over the bridge", !!info.baseDir, info.baseDir || info.error);
    await until(() => mainWindow.webContents.executeJavaScript("!!document.querySelector('.sidebar')"));
    const libraryText = await mainWindow.webContents.executeJavaScript("document.body.innerText.includes('Library')");
    log("interface rendered", libraryText);

    // 2. Browser tab.
    const ua = browserSession.getUserAgent();
    log("browser reports a plain Chromium user agent", !/Electron|open-?launcher/i.test(ua), ua);
    const id = newTab(site + "/");
    const tab = tabs.get(id);
    await until(() => tab.view.webContents.getTitle() === "Self-test");
    log("browser tab loads a page", tab.view.webContents.getTitle() === "Self-test");

    // 3. Popup opens as a real tab with the Referer.
    const before = tabs.size;
    await tab.view.webContents.executeJavaScript("document.getElementById('pop').click()", true);
    const popupSeen = await until(() => seen.find((s) => s.url === "/second"));
    log("popup opens as a new tab", tabs.size === before + 1, `${tabs.size - before} new tab(s)`);
    log("popup request carries the Referer", popupSeen?.referer === site + "/", popupSeen?.referer || "none");

    // 4. Fast download (aria2) with the site's cookie and Referer.
    const downloadsBefore = new Set((await coreCall("list_downloads")).map((d) => d.id));
    await tab.view.webContents.executeJavaScript(`location.href = '${site}/fast.zip'`);
    const fast = await until(async () => (await coreCall("list_downloads")).find((d) => !downloadsBefore.has(d.id) && d.url.endsWith("/fast.zip")));
    const aria2Hit = await until(() => seen.find((s) => s.url === "/fast.zip" && !s.browser));
    log("download handed to the fast downloader", !!fast && !!aria2Hit, fast ? `status ${fast.status}` : "no record");
    log("fast downloader sent cookie + Referer", !!aria2Hit && aria2Hit.cookie.includes("session=st123") && aria2Hit.referer.startsWith(site), aria2Hit ? `cookie="${aria2Hit.cookie}" referer="${aria2Hit.referer}"` : "");
    const fastDone = fast && (await until(async () => (await coreCall("list_downloads")).find((d) => d.id === fast.id && ["ready", "failed"].includes(d.status))));
    log("fast download extracted into the library", fastDone?.status === "ready", fastDone?.result || fastDone?.error || "");

    // 5. A host that refuses the fast downloader: the browser finishes it.
    await tab.view.webContents.executeJavaScript(`location.href = '${site}/browser-only.zip'`);
    const viaBrowser = await until(async () =>
      (await coreCall("list_downloads")).find((d) => !downloadsBefore.has(d.id) && d.browserManaged && ["ready", "failed"].includes(d.status)),
    40000);
    log("refused download finished by the browser and extracted", viaBrowser?.status === "ready", viaBrowser?.result || viaBrowser?.error || "no record");

    // 6. Magnet link.
    await tab.view.webContents.loadURL(site + "/");
    await until(() => tab.view.webContents.getTitle() === "Self-test");
    await tab.view.webContents.executeJavaScript("document.getElementById('mag').click()", true);
    const magnet = await until(async () => (await coreCall("list_downloads")).find((d) => !downloadsBefore.has(d.id) && d.url.startsWith("magnet:")));
    log("magnet link goes to Downloads", !!magnet, magnet ? magnet.status : "");

    // 7. Ad blocking.
    const blocker = await until(() => getBlocker(), 60000);
    if (blocker) {
      const { Request } = require("@ghostery/adblocker");
      const ad = blocker.match(Request.fromRawDetails({ url: "https://securepubads.g.doubleclick.net/tag/js/gpt.js", type: "script", sourceUrl: "https://example.com/" }));
      const ok = blocker.match(Request.fromRawDetails({ url: "https://example.com/app.js", type: "script", sourceUrl: "https://example.com/" }));
      log("ad blocker blocks an ad script", ad.match === true);
      log("ad blocker allows a normal script", ok.match === false);
    } else {
      log("ad blocker loaded", false, "filter lists didn't load");
    }

    // Clean up what the test created.
    for (const d of await coreCall("list_downloads")) {
      if (!downloadsBefore.has(d.id)) {
        await coreCall("cancel_download", { id: d.id, deleteFiles: true }).catch(() => {});
        if (d.result && path.basename(d.result).startsWith("openlauncher-selftest") && d.result.startsWith(library)) {
          fs.rmSync(d.result, { recursive: true, force: true });
        }
      }
    }
  } catch (e) {
    log("self-test crashed", false, e.stack);
  }
  server.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  const failed = results.filter((r) => r.startsWith("FAIL")).length;
  const summary = `${results.length - failed}/${results.length} passed`;
  fs.writeFileSync(path.join(os.homedir(), ".openlauncher", "logs", "electron-selftest.log"), results.join("\n") + `\n${summary}\n`);
  console.log(summary);
  setTimeout(() => require("electron").app.quit(), 500);
};
