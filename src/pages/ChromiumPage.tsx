import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, ChromiumStatus, PROVIDER_LABEL, Rect, Settings, errorText } from "../api";
import "../styles/browser.css";

/**
 * The bundled Chromium. On Windows its window is docked into the area below the bar;
 * on Linux it opens as its own window.
 */
export default function ChromiumPage({
  settings,
  notify,
  windows,
}: {
  settings: Settings;
  notify: (m: string) => void;
  windows: boolean;
}) {
  const [status, setStatus] = useState<ChromiumStatus | null>(null);
  const [address, setAddress] = useState("");
  const [activity, setActivity] = useState<{ text: string; error?: boolean }[]>([]);
  const [busy, setBusy] = useState(false);
  const dockRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api.chromiumStatus().then(setStatus);
    api.chromiumCheckUpdate().catch(() => {});
    const add = (text: string, error = false) => setActivity((a) => [{ text, error }, ...a].slice(0, 4));
    const un = [
      listen<ChromiumStatus>("chromium-status", (e) => setStatus(e.payload)),
      listen<{ url: string; handledBy: string }>("browser-download", (e) => {
        const url = e.payload.url;
        const name = url.startsWith("magnet:")
          ? new URLSearchParams(url.slice(url.indexOf("?"))).get("dn") ?? "Magnet link"
          : decodeURIComponent(url.split("?")[0].split("/").pop() || "file");
        const via =
          e.payload.handledBy === "browser" ? "downloading in the browser" : e.payload.handledBy === "aria2" ? "fast download" : e.payload.handledBy;
        add(`${name} sent to Downloads (${via})`);
      }),
      listen<string>("browser-error", (e) => add(e.payload, true)),
    ];
    return () => {
      un.forEach((p) => p.then((f) => f()));
    };
  }, []);

  // Windows: keep the docked browser over the dock area, and hide it on other pages.
  useEffect(() => {
    if (!windows) return;
    const el = dockRef.current;
    if (!el) return;
    const rect = (): Rect => {
      const r = el.getBoundingClientRect();
      return { x: r.left, y: r.top, width: Math.max(1, r.width), height: Math.max(1, r.height) };
    };
    const place = () => api.chromiumDock(rect(), true).catch(() => {});
    place();
    const ro = new ResizeObserver(place);
    ro.observe(el);
    window.addEventListener("resize", place);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", place);
      api.chromiumDock(rect(), false).catch(() => {});
    };
  }, [windows, status?.docked]);

  const open = async (url?: string) => {
    setBusy(true);
    try {
      await api.chromiumOpen(url);
      setAddress("");
    } catch (e) {
      notify(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  if (!status) return <div className="loading">Loading…</div>;
  const running = status.state === "running";
  const installing = status.state === "installing" || status.state === "starting";
  const updateAvailable = !!(status.version && status.latest && status.version !== status.latest);
  const showDock = windows && running && status.docked;

  const info = (
    <ul className="help browser-notes">
      <li>
        Downloads go straight to <b>Downloads</b> and are extracted into your library.{" "}
        {settings.sendBrowserDownloadsToAria2
          ? "They use the fast downloader (aria2) with the site's cookies; if a site refuses it, the browser finishes the download itself."
          : "The browser downloads files itself (the fast downloader is off in Settings)."}
      </li>
      <li>
        Magnet links go to Downloads{settings.debridProvider ? ` through ${PROVIDER_LABEL[settings.debridProvider]}` : ""}. Right-click a link
        or page for “Send link to Open Launcher” and “Send this page to … debrid”.
      </li>
      <li>uBlock Origin Lite blocks ads and trackers. Click its icon in the browser's toolbar to turn it off for a site.</li>
      {!windows && <li>The browser opens in its own window (Wayland doesn't allow one app's window inside another's).</li>}
    </ul>
  );

  return (
    <div className={`chromium-page ${showDock ? "docked" : ""}`}>
      <div className="chromium-bar">
        <input
          value={address}
          onChange={(e) => setAddress(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && open(address)}
          placeholder={running ? "Open a site in a new tab" : "Search or enter an address"}
          disabled={installing}
        />
        <button className="main" disabled={installing || busy} onClick={() => open(address || undefined)}>
          {running ? "Open" : "Open browser"}
        </button>
        <button
          title={updateAvailable ? `Chromium ${status.latest} is available` : "Reinstall Chromium"}
          disabled={running || installing}
          onClick={() => api.chromiumUpdate().catch((e) => notify(errorText(e)))}
        >
          {status.version ? (updateAvailable ? "Update browser" : "Reinstall") : "Install"}
        </button>
        <button onClick={() => api.browserOpenLog().catch((e) => notify(errorText(e)))}>Activity log</button>
        {status.version && <span className="help">Chromium {status.version}</span>}
      </div>

      {activity.length > 0 && (
        <div className="chromium-activity">
          {activity.map((a, i) => (
            <span key={i} className={`small ${a.error ? "warn" : "ok-text"}`}>
              {a.text}
            </span>
          ))}
        </div>
      )}

      {showDock ? (
        <div className="chromium-dock" ref={dockRef} />
      ) : (
        <div className="chromium-info">
          <section className="sec">
            {status.state === "missing" && !installing && (
              <p className="help">
                The browser is a full Chromium. The first time you open it, it downloads once ({windows ? "about 350 MB" : "about 250 MB"}) from
                Google and is then ready instantly.
              </p>
            )}
            {installing && (
              <>
                <div className="progress">
                  <div style={{ width: `${Math.round(status.progress * 100)}%` }} />
                </div>
                <div className="note">{status.message ?? "Working…"}</div>
              </>
            )}
            {status.state === "error" && status.message && <p className="help warn">{status.message}</p>}
            {running && !windows && <p className="help ok-text">The browser is open in its own window.</p>}
            {running && windows && !status.docked && <p className="help">Placing the browser…</p>}
            {info}
            {updateAvailable && running && <p className="help">Close the browser to update it to {status.latest}.</p>}
          </section>
        </div>
      )}
    </div>
  );
}
