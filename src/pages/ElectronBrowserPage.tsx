import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { PROVIDER_LABEL, Settings, api, errorText } from "../api";
import Icon from "../components/Icon";
import "../styles/browser.css";

/** Electron edition: the browser lives inside this page, with real Chromium tabs. */

type Tab = { id: string; url: string; title: string; loading: boolean; canGoBack: boolean; canGoForward: boolean; adblock: boolean };
type TabsState = { tabs: Tab[]; active: string | null; adblock: { state: string; message: string | null } };
type Rect = { x: number; y: number; width: number; height: number };

const browser = () => window.openLauncher.browser;

export function isElectron(): boolean {
  return typeof window !== "undefined" && !!(window as unknown as { openLauncher?: { electron?: boolean } }).openLauncher?.electron;
}

export default function ElectronBrowserPage({ settings, notify }: { settings: Settings; notify: (m: string) => void }) {
  const viewRef = useRef<HTMLDivElement>(null);
  const addressRef = useRef<HTMLInputElement>(null);
  const editing = useRef(false);
  const [state, setState] = useState<TabsState>({ tabs: [], active: null, adblock: { state: "loading", message: null } });
  const [address, setAddress] = useState("");
  const [status, setStatus] = useState<{ text: string; error?: boolean } | null>(null);
  const active = state.tabs.find((t) => t.id === state.active);

  useEffect(() => {
    if (!editing.current) setAddress(active?.url ?? "");
  }, [active?.id, active?.url]);

  useEffect(() => {
    const el = viewRef.current;
    if (!el) return;
    const rect = (): Rect => {
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.left), y: Math.round(r.top), width: Math.max(1, Math.round(r.width)), height: Math.max(1, Math.round(r.height)) };
    };
    browser().settingsChanged();
    browser().show(rect());
    const place = () => browser().bounds(rect());
    const ro = new ResizeObserver(place);
    ro.observe(el);
    window.addEventListener("resize", place);
    const offTabs = browser().onTabs((data: TabsState) => setState(data));
    const offFocus = browser().onFocusAddress(() => addressRef.current?.focus());
    const un = [
      listen<{ url: string; handledBy: string }>("browser-download", (e) => {
        const url = e.payload.url;
        const name = url.startsWith("magnet:")
          ? new URLSearchParams(url.slice(url.indexOf("?"))).get("dn") ?? "Magnet link"
          : decodeURIComponent(url.split("?")[0].split("/").pop() || "file");
        const via =
          e.payload.handledBy === "browser" ? "downloading in the browser" : e.payload.handledBy === "aria2" ? "fast download" : `via ${e.payload.handledBy}`;
        setStatus({ text: `${name} sent to Downloads (${via})` });
      }),
      listen<string>("browser-error", (e) => setStatus({ text: e.payload, error: true })),
    ];
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", place);
      offTabs();
      offFocus();
      un.forEach((p) => p.then((f) => f()));
      browser().hide();
    };
  }, []);

  const go = (url: string) => {
    editing.current = false;
    browser().navigate(url);
  };

  const sendToDebrid = async () => {
    try {
      const via = await api.debridSend(await browser().currentUrl());
      setStatus({ text: `Sent this page to ${via}` });
    } catch (e) {
      setStatus({ text: errorText(e), error: true });
    }
  };

  const shieldOn = state.adblock.state === "ready" && active?.adblock;
  const shieldTitle =
    state.adblock.state !== "ready"
      ? state.adblock.message ?? "Ad blocking is loading…"
      : active?.adblock
        ? "Blocking ads and trackers (uBlock Origin and EasyList filters). Click to allow ads on this site."
        : "Ads allowed on this site. Click to block them again.";

  return (
    <div className="browser-page">
      <div className="tab-strip">
        {state.tabs.map((t) => (
          <div
            key={t.id}
            className={`browser-tab ${t.id === state.active ? "active" : ""}`}
            onClick={() => browser().selectTab(t.id)}
            onAuxClick={(e) => e.button === 1 && browser().closeTab(t.id)}
            title={t.url}
          >
            {t.loading && <span className="spinner" />}
            <span className="ellipsis">{t.title}</span>
            <button
              className="tab-close"
              aria-label="Close tab"
              onClick={(e) => {
                e.stopPropagation();
                browser().closeTab(t.id);
              }}
            >
              <Icon name="close" />
            </button>
          </div>
        ))}
        <button className="icon-btn new-tab" title="New tab (Ctrl+T)" aria-label="New tab (Ctrl+T)" onClick={() => browser().newTab()}>
          <Icon name="plus" />
        </button>
      </div>
      <div className="browser-bar">
        <button className="icon-btn" title="Back" aria-label="Back" disabled={!active?.canGoBack} onClick={() => browser().action("back")}>
          <Icon name="back" />
        </button>
        <button className="icon-btn" title="Forward" aria-label="Forward" disabled={!active?.canGoForward} onClick={() => browser().action("forward")}>
          <Icon name="forward" />
        </button>
        <button className="icon-btn" title={active?.loading ? "Stop" : "Reload"} aria-label={active?.loading ? "Stop" : "Reload"} onClick={() => browser().action(active?.loading ? "stop" : "reload")}>
          <Icon name={active?.loading ? "close" : "reload"} />
        </button>
        <button className="icon-btn" title="Home" aria-label="Home" onClick={() => go(settings.browserHome)}>
          <Icon name="home" />
        </button>
        <input
          ref={addressRef}
          className="address"
          value={address}
          onFocus={(e) => {
            editing.current = true;
            e.target.select();
          }}
          onBlur={() => (editing.current = false)}
          onChange={(e) => setAddress(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && go(address)}
          placeholder="Search or enter address"
          spellCheck={false}
        />
        <button className={`icon-btn shield ${shieldOn ? "main on" : "off"}`} title={shieldTitle} aria-label={shieldTitle} aria-pressed={!!shieldOn} onClick={() => browser().toggleAdblock()}>
          <Icon name="shield" />
        </button>
        {settings.debridProvider && (
          <button className="icon-btn" title={`Send this page's link to ${PROVIDER_LABEL[settings.debridProvider]}`} aria-label={`Send this page's link to ${PROVIDER_LABEL[settings.debridProvider]}`} onClick={sendToDebrid}>
            <Icon name="bolt" />
          </button>
        )}
        <button className="icon-btn" title="Browser activity log" aria-label="Browser activity log" onClick={() => api.browserOpenLog().catch((e) => notify(errorText(e)))}>
          <Icon name="menu" />
        </button>
      </div>
      <div className="browser-status">
        <span className="warn small ellipsis">{state.adblock.state === "error" ? state.adblock.message : ""}</span>
        {status && (
          <span className={`small ${status.error ? "warn" : "ok-text"}`} onClick={() => setStatus(null)}>
            {status.text}
          </span>
        )}
      </div>
      <div className="browser-view" ref={viewRef}>
        <span className="muted">Loading browser…</span>
      </div>
    </div>
  );
}
