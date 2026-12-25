import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, AdblockStatus, BrowserTabs, PROVIDER_LABEL, Rect, Settings, errorText } from "../api";
import Icon from "../components/Icon";

/**
 * Tab strip + toolbar for the built-in browser. Each tab is a native webview that the
 * backend layers exactly over the `.browser-view` box below and moves when it resizes.
 */
export default function BrowserPage({ settings, notify }: { settings: Settings; notify: (m: string) => void }) {
  const viewRef = useRef<HTMLDivElement>(null);
  const [tabs, setTabs] = useState<BrowserTabs>({ tabs: [], active: null });
  const [address, setAddress] = useState("");
  const editingRef = useRef(false);
  const [status, setStatus] = useState<{ text: string; error?: boolean } | null>(null);
  const [adblock, setAdblock] = useState<AdblockStatus | null>(null);

  const active = tabs.tabs.find((t) => t.id === tabs.active);

  // Keep the address bar in sync with the active tab unless the user is typing.
  useEffect(() => {
    if (!editingRef.current) setAddress(active?.url ?? "");
  }, [active?.id, active?.url]);

  useEffect(() => {
    const el = viewRef.current;
    if (!el) return;
    const rect = (): Rect => {
      const r = el.getBoundingClientRect();
      return { x: r.left, y: r.top, width: Math.max(1, r.width), height: Math.max(1, r.height) };
    };
    api
      .browserShow(rect())
      .then(setTabs)
      .catch((e) => setStatus({ text: errorText(e), error: true }));
    api.adblockStatus().then(setAdblock);
    const ro = new ResizeObserver(() => api.browserBounds(rect()).catch(() => {}));
    ro.observe(el);
    const onResize = () => api.browserBounds(rect()).catch(() => {});
    window.addEventListener("resize", onResize);

    const unlisten = [
      listen<BrowserTabs>("browser-tabs", (e) => setTabs(e.payload)),
      listen<AdblockStatus>("adblock-status", (e) => setAdblock(e.payload)),
      listen<{ url: string; handledBy: string }>("browser-download", (e) => {
        const raw = e.payload.url.startsWith("magnet:")
          ? new URLSearchParams(e.payload.url.slice(e.payload.url.indexOf("?"))).get("dn") ?? "Magnet link"
          : decodeURIComponent(e.payload.url.split("?")[0].split("/").pop() || "file");
        const via =
          e.payload.handledBy === "browser" ? " (downloading in browser)" : e.payload.handledBy === "aria2" ? "" : ` via ${e.payload.handledBy}`;
        setStatus({ text: `${raw} sent to Downloads${via}` });
      }),
      listen<string>("browser-error", (e) => setStatus({ text: e.payload, error: true })),
    ];

    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onResize);
      unlisten.forEach((p) => p.then((f) => f()));
      api.browserHide().catch(() => {});
    };
  }, []);

  const go = (url: string) => {
    editingRef.current = false;
    api.browserNavigate(url).catch((e) => notify(errorText(e)));
  };

  const sendToDebrid = async () => {
    try {
      const url = await api.browserCurrentUrl();
      const via = await api.debridSend(url);
      setStatus({ text: `Sent this page to ${via}` });
    } catch (e) {
      setStatus({ text: errorText(e), error: true });
    }
  };

  const shieldTitle = !adblock?.enabled
    ? "Ad blocking is off (Settings)"
    : adblock.state !== "ready"
      ? `Ad blocking: ${adblock.state}…`
      : active?.adblock
        ? `Blocking ads (${adblock.ruleCount.toLocaleString()} rules). Click to allow ads in this tab.`
        : "Ads allowed in this tab. Click to block again.";

  return (
    <div className="browser-page">
      <div className="tab-strip">
        {tabs.tabs.map((t) => (
          <div
            key={t.id}
            className={`browser-tab ${t.id === tabs.active ? "active" : ""}`}
            onClick={() => api.browserSelectTab(t.id)}
            onAuxClick={(e) => e.button === 1 && api.browserCloseTab(t.id)}
            title={t.url}
          >
            {t.loading && <span className="spinner" />}
            <span className="ellipsis">{t.title || hostOf(t.url) || "New tab"}</span>
            <button
              className="tab-close"
              onClick={(e) => {
                e.stopPropagation();
                api.browserCloseTab(t.id);
              }}
              aria-label="Close tab"
            >
              <Icon name="close" />
            </button>
          </div>
        ))}
        <button className="icon-btn new-tab" title="New tab" aria-label="New tab" onClick={() => api.browserNewTab().catch((e) => notify(errorText(e)))}>
          <Icon name="plus" />
        </button>
      </div>

      <div className="browser-bar">
        <button className="icon-btn" title="Back" aria-label="Back" onClick={() => api.browserAction("back")}>
          <Icon name="back" />
        </button>
        <button className="icon-btn" title="Forward" aria-label="Forward" onClick={() => api.browserAction("forward")}>
          <Icon name="forward" />
        </button>
        <button
          className="icon-btn"
          title={active?.loading ? "Stop" : "Reload"}
          onClick={() => api.browserAction(active?.loading ? "stop" : "reload")}
        >
          <Icon name={active?.loading ? "close" : "reload"} />
        </button>
        <button className="icon-btn" title="Home" aria-label="Home" onClick={() => go(settings.browserHome)}>
          <Icon name="home" />
        </button>
        <input
          className="address"
          value={address}
          onFocus={(e) => {
            editingRef.current = true;
            e.target.select();
          }}
          onBlur={() => (editingRef.current = false)}
          onChange={(e) => setAddress(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && go(address)}
          placeholder="Search or enter address"
          spellCheck={false}
        />
        {adblock?.state !== "unavailable" && <button
          className={`icon-btn shield ${adblock?.enabled && adblock.state === "ready" && active?.adblock ? "on" : "off"}`}
          title={shieldTitle}
          disabled={!adblock?.enabled}
          onClick={() => api.browserToggleTabAdblock().catch((e) => notify(errorText(e)))}
        >
          <Icon name="shield" />
        </button>}
        {settings.debridProvider && (
          <button className="icon-btn" title={`Send this page's link to ${PROVIDER_LABEL[settings.debridProvider]}`} aria-label={`Send this page's link to ${PROVIDER_LABEL[settings.debridProvider]}`} onClick={sendToDebrid}>
            <Icon name="bolt" />
          </button>
        )}
        <button className="icon-btn" title="Browser activity log: what each tab loaded, popups, downloads and blocked ads" aria-label="Browser activity log: what each tab loaded, popups, downloads and blocked ads" onClick={() => api.browserOpenLog().catch((e) => notify(errorText(e)))}>
          <Icon name="menu" />
        </button>
      </div>
      <div className="browser-status">
        <span className="muted small ellipsis">
          {adblock?.enabled && adblock.state !== "ready" && adblock.state !== "off" && adblock.state !== "unavailable" ? `Ad blocking: ${adblock.message ?? adblock.state}` : ""}
        </span>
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

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return "";
  }
}
