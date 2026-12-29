import { useCallback, useEffect, useState } from "react";
// Styles first: each page imports its own stylesheet, which has to land after these two.
import "./App.css";
import "./look.css";
import { listen } from "@tauri-apps/api/event";
import { api, artSrc, Download, Game, Settings, SystemInfo, errorText } from "./api";
import LibraryPage from "./pages/LibraryPage";
import DownloadsPage from "./pages/DownloadsPage";
import ProtonPage from "./pages/ProtonPage";
import ChromiumPage from "./pages/ChromiumPage";
import ElectronBrowserPage, { isElectron } from "./pages/ElectronBrowserPage";
import SettingsPage from "./pages/SettingsPage";
import DevicesPage from "./pages/DevicesPage";
import AboutPage from "./pages/AboutPage";
import Icon from "./components/Icon";

export type Page = "library" | "downloads" | "devices" | "proton" | "browser" | "settings" | "about";

const NAV: { id: Page; label: string }[] = [
  { id: "library", label: "Library" },
  { id: "browser", label: "Browser" },
  { id: "downloads", label: "Downloads" },
  { id: "devices", label: "Devices" },
  { id: "proton", label: "Proton" },
  { id: "settings", label: "Settings" },
];

export default function App() {
  const [page, setPage] = useState<Page>("library");
  // Bumped when the Library tab is clicked, so an open game page goes back to the grid.
  const [libraryHome, setLibraryHome] = useState(0);
  // Which Settings section to bring into view when another page sends the user there.
  const [settingsSection, setSettingsSection] = useState<string | null>(null);
  const [games, setGames] = useState<Game[]>([]);
  const [running, setRunning] = useState<Set<string>>(new Set());
  const [downloads, setDownloads] = useState<Download[]>([]);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [info, setInfo] = useState<SystemInfo | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  // The game whose page is open, if any: its artwork is what sits behind the window.
  const [focusGame, setFocusGame] = useState<string | null>(null);

  const notify = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((t) => (t === msg ? null : t)), 5000);
  }, []);

  const refreshGames = useCallback(async () => {
    setGames(await api.listGames());
    setRunning(new Set(await api.runningGames()));
  }, []);

  useEffect(() => {
    refreshGames();
    api.listDownloads().then(setDownloads);
    api.getSettings().then(setSettings);
    api.systemInfo().then(setInfo);

    const unlisten = [
      listen<Download[]>("downloads", (e) => setDownloads(e.payload)),
      listen<{ id: string; running: boolean; exitCode: number | null }>("game-status", (e) => {
        setRunning((prev) => {
          const next = new Set(prev);
          if (e.payload.running) next.add(e.payload.id);
          else next.delete(e.payload.id);
          return next;
        });
        if (!e.payload.running) api.listGames().then(setGames);
      }),
      listen("library-changed", () => refreshGames()),
      listen<string>("download-ready", () => notify("A download finished extracting and is ready to add to your library.")),
      listen("proton-installed", () => notify("Proton installed.")),
      listen<Settings>("settings-changed", (e) => setSettings(e.payload)),
    ];
    return () => {
      unlisten.forEach((p) => p.then((f) => f()));
    };
  }, [refreshGames, notify]);


  const activeDownloads = downloads.filter((d) => ["remote", "waiting", "active", "processing"].includes(d.status)).length;
  const readyDownloads = downloads.filter((d) => d.status === "ready" || d.status === "multipart").length;

  const run = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      notify(errorText(e));
    }
  };

  if (!settings || !info) return <div className="loading">Loading…</div>;

  // Behind everything: the open game's artwork, else the most recently played game's.
  const backdropGame =
    (page === "library" && games.find((g) => g.id === focusGame)) ||
    [...games].filter((g) => g.art?.hero || g.art?.header).sort((a, b) => (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0))[0];
  const backdrop = artSrc(backdropGame?.art?.hero ?? backdropGame?.art?.header ?? null);

  return (
    <div className={`app theme-${settings.theme}`}>
      {backdrop && <div className="backdrop" style={{ "--art": `url("${backdrop}")` } as React.CSSProperties} />}
      <nav className="sidebar">
        <div className="brand">Open Launcher</div>
        {NAV.filter((n) => !(n.id === "proton" && info.os === "windows")).map((n) => (
          <button key={n.id} className={`nav-item ${page === n.id ? "active" : ""}`} aria-current={page === n.id ? "page" : undefined} onClick={() => {
              setPage(n.id);
              setSettingsSection(null);
              if (n.id === "library") setLibraryHome((k) => k + 1);
            }}>
            <Icon name={n.id} />
            {n.label}
            {n.id === "downloads" && activeDownloads > 0 && <span className="badge">{activeDownloads}</span>}
            {n.id === "downloads" && readyDownloads > 0 && <span className="badge ready">{readyDownloads}</span>}
          </button>
        ))}
        <div className="sidebar-foot">
          {!info.aria2Available && <div className="warn small">aria2 not found</div>}
          {running.size > 0 && <div className="small muted">{running.size} game(s) running</div>}
          <button className={`nav-item ${page === "about" ? "active" : ""}`} onClick={() => setPage("about")}>
            <Icon name="about" />
            About
          </button>
        </div>
      </nav>

      <main className="content">
        {page === "library" && (
          <LibraryPage
            homeToken={libraryHome}
            windows={info.os === "windows"}
            games={games}
            running={running}
            settings={settings}
            readyCount={readyDownloads}
            onChanged={refreshGames}
            onGoDownloads={() => setPage("downloads")}
            onFocusGame={setFocusGame}
            run={run}
          />
        )}
        {page === "downloads" && <DownloadsPage downloads={downloads} onImported={refreshGames} run={run} />}
        {page === "proton" && <ProtonPage settings={settings} info={info} run={run} notify={notify} />}
        {page === "browser" &&
          (isElectron() ? (
            <ElectronBrowserPage settings={settings} notify={notify} />
          ) : (
            <ChromiumPage settings={settings} notify={notify} windows={info.os === "windows"} />
          ))}
        {page === "about" && <AboutPage windows={info.os === "windows"} />}
        {page === "devices" && (
          <DevicesPage settings={settings} games={games} onGoSettings={() => { setSettingsSection("sync"); setPage("settings"); }} run={run} />
        )}
        {page === "settings" && (
          <SettingsPage
            section={settingsSection}
            settings={settings}
            info={info}
            onSaved={(s) => {
              setSettings(s);
              notify("Settings saved.");
            }}
            run={run}
          />
        )}
      </main>

      {toast && (
        <div className="toast" onClick={() => setToast(null)}>
          {toast}
        </div>
      )}
    </div>
  );
}
