import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, OverlayCorner, OverlayLevel, ProtonInstall, Runner, Settings, SystemInfo } from "../api";
import DebridSettings from "../components/DebridSettings";

export default function SettingsPage({
  settings,
  info,
  onSaved,
  run,
}: {
  settings: Settings;
  info: SystemInfo;
  onSaved: (s: Settings) => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [s, setS] = useState<Settings>(settings);
  const win = info.os === "windows";
  const [protons, setProtons] = useState<ProtonInstall[]>([]);
  useEffect(() => {
    api.listProton().then(setProtons);

  }, []);
  const reloadSettings = async () => {
    const fresh = await api.getSettings();
    setS((prev) => ({ ...prev, debridProvider: fresh.debridProvider }));
    onSaved(fresh);
  };

  const set = <K extends keyof Settings>(key: K, value: Settings[K]) => setS((prev) => ({ ...prev, [key]: value }));
  const setOverlay = (patch: Partial<Settings["overlay"]>) => setS((prev) => ({ ...prev, overlay: { ...prev.overlay, ...patch } }));
  const [fpsNote, setFpsNote] = useState<string | null>(null);
  const dirty = JSON.stringify(s) !== JSON.stringify(settings);

  const pickLibrary = async () => {
    const dir = await open({ directory: true, defaultPath: s.libraryPath });
    if (typeof dir === "string") set("libraryPath", dir);
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Settings</h1>
        <button className="primary" disabled={!dirty} onClick={() => run(async () => onSaved(await api.saveSettings(s)))}>
          Save
        </button>
      </header>

      <section className="card form">
        <h3>Library</h3>
        <label className="field">
          <span>Library folder</span>
          <div className="row">
            <input value={s.libraryPath} onChange={(e) => set("libraryPath", e.target.value)} />
            <button onClick={pickLibrary}>Browse…</button>
            <button onClick={() => run(() => api.openFolder(s.libraryPath))}>Open</button>
          </div>
          <div className="small muted">Downloaded games are extracted here. Existing games aren't moved.</div>
        </label>
      </section>

      <section className="card form">
        <h3>Running games</h3>
        {!win && (
        <>
        <div className="field-row">
          <label className="field">
            <span>Default Proton</span>
            <select value={s.defaultProton ?? ""} onChange={(e) => set("defaultProton", e.target.value || null)}>
              <option value="">Newest installed</option>
              {protons.map((p) => (
                <option key={p.path} value={p.path}>
                  {p.name} · {p.source}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>Default runner</span>
            <select value={s.defaultRunner} onChange={(e) => set("defaultRunner", e.target.value as Runner)}>
              <option value="umu" disabled={!info.umuAvailable}>
                umu-launcher {info.umuAvailable ? "" : "(not installed)"}
              </option>
              <option value="proton">Proton direct</option>
            </select>
          </label>
        </div>
        <div className="small muted">
          umu-launcher runs Proton inside the Steam Linux Runtime, the same way Steam does, without needing Steam.
          The first launch downloads the runtime, which takes a few minutes. "Proton direct" calls Proton's script the way the original
          Qt launcher did.
        </div>
        </>
        )}
        <label className="field">
          <span>Default launch options</span>
          <input
            value={s.defaultLaunchOptions}
            onChange={(e) => set("defaultLaunchOptions", e.target.value)}
            placeholder="e.g. gamemoderun %command%"
            spellCheck={false}
          />
          <div className="small muted">Used for games that have no launch options of their own.</div>
        </label>
      </section>

      <section className="card form">
        <h3>In-game overlay</h3>
        <div className="small muted">
          Press the controller's Guide button (the Xbox button) while a game runs to open a menu over it: return to the
          game, return to the desktop, or show statistics in a corner.{" "}
          {win
            ? "Windows games never see the Guide button, so nothing is taken from them."
            : "The game runs inside gamescope, and the launcher holds the controller while the menu is open, so the game gets none of those presses."}
        </div>
        <label className="check">
          <input type="checkbox" checked={s.overlay.enabled} onChange={(e) => setOverlay({ enabled: e.target.checked })} />
          Watch the Guide button while a game is running
        </label>
        <label className="check">
          <input type="checkbox" checked={s.overlay.showStats} onChange={(e) => setOverlay({ showStats: e.target.checked })} />
          Show statistics as soon as a game starts (the menu can turn them on and off at any time)
        </label>
        {win && (
        <label className="check">
          <input type="checkbox" checked={s.overlay.pauseGame} onChange={(e) => setOverlay({ pauseGame: e.target.checked })} />
          Pause the game while the menu is open. Windows gives controller input to every program that asks for it, so
          without this your button presses in the menu also reach the game. The game is frozen in place and continues
          the moment the menu closes; turn this off for online games that drop the connection when paused.
        </label>
        )}
        {!win && (
          <div className="small muted">
            Needs gamescope{info.gamescopeAvailable ? ", which is installed" : ", which is not installed: sudo pacman -S gamescope (Arch) or sudo apt install gamescope (Debian, Ubuntu)"}.
            FPS comes from gamescope's own frame timings, GPU figures from the amdgpu or NVIDIA driver (on Intel, from the kernel's GPU accounting), temperatures from
            the kernel's sensors. Without gamescope, games run as before and the overlay stays off.
          </div>
        )}
        <div className="field-row">
          <label className="field">
            <span>Position</span>
            <select value={s.overlay.position} onChange={(e) => setOverlay({ position: e.target.value as OverlayCorner })}>
              <option value="top-left">Upper left</option>
              <option value="top-right">Upper right</option>
              <option value="bottom-left">Lower left</option>
              <option value="bottom-right">Lower right</option>
            </select>
          </label>
          <label className="field">
            <span>Level of detail</span>
            <select value={s.overlay.level} onChange={(e) => setOverlay({ level: e.target.value as OverlayLevel })}>
              <option value="fps">FPS</option>
              <option value="standard">FPS, CPU, GPU, RAM</option>
              <option value="full">FPS, CPU + temperature, GPU + temperature, VRAM, RAM</option>
            </select>
          </label>
        </div>
        {win && (
          <>
            <div className="small muted">
              Frame times come from Intel's PresentMon, which Windows only lets administrators and members of the
              "Performance Log Users" group read. If the FPS shows a dash, add yourself to that group here (Windows will
              ask for permission once), then sign out and back in. GPU figures come from the graphics driver or Windows'
              own counters, and only NVIDIA's driver reports a temperature. For CPU temperature, and GPU temperature on AMD and
              Intel, run LibreHardwareMonitor with its Options, Remote Web Server turned on (the default port, 8085);
              Windows has no other way to read them. The menu's statistics page lists where each figure comes from on
              this machine.
            </div>
            <div className="actions">
              <button
                onClick={() =>
                  run(async () => {
                    setFpsNote(await api.overlayAllowFps());
                  })
                }
              >
                Allow FPS counter
              </button>
              {fpsNote && <span className="small ok-text">{fpsNote}</span>}
            </div>
          </>
        )}
      </section>

      <section className="card form">
        <h3>Downloads</h3>
        <label className="check">
          <input
            type="checkbox"
            checked={s.sendBrowserDownloadsToAria2}
            onChange={(e) => set("sendBrowserDownloadsToAria2", e.target.checked)}
          />
          Send browser downloads to the fast downloader (aria2: several connections, pause and resume), with the site's cookies. Untick this to let the browser download files itself.
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={s.deleteArchiveAfterExtract}
            onChange={(e) => set("deleteArchiveAfterExtract", e.target.checked)}
          />
          Delete archives after they're extracted successfully
        </label>
        <div className="field-row">
          <label className="field">
            <span>Downloads at once</span>
            <input
              type="number"
              min={1}
              max={10}
              value={s.maxConcurrentDownloads}
              onChange={(e) => set("maxConcurrentDownloads", Number(e.target.value))}
            />
          </label>
          <label className="field">
            <span>Connections per server (restart to apply)</span>
            <input
              type="number"
              min={1}
              max={16}
              value={s.connectionsPerServer}
              onChange={(e) => set("connectionsPerServer", Number(e.target.value))}
            />
          </label>
        </div>
      </section>

      <section className="card form">
        <h3>Debrid service</h3>
        <div className="small muted">
          Real-Debrid and TorBox download torrents and files from one-click hosters on their own servers. Links then
          come down at full speed over HTTPS, and you don't torrent from your own connection. Link an account and pick
          which one to use.
        </div>
        <DebridSettings onChanged={reloadSettings} />
        <label className="check">
          <input type="checkbox" checked={s.debridForMagnets} onChange={(e) => set("debridForMagnets", e.target.checked)} />
          Send magnet links to the debrid service. When off, they're torrented locally with aria2.
        </label>
        <label className="check">
          <input type="checkbox" checked={s.debridForHosters} onChange={(e) => set("debridForHosters", e.target.checked)} />
          Send links to supported file hosters (1fichier, Mega, Rapidgator…) through the debrid service. In the
          browser, the ⚡ button sends the page you're on.
        </label>
      </section>

      <section className="card form">
        <h3>Browser</h3>
        <label className="field">
          <span>Home page</span>
          <input value={s.browserHome} onChange={(e) => set("browserHome", e.target.value)} />
        </label>
        <div className="small muted">
          The browser is a full Chromium with uBlock Origin Lite, using its own profile in ~/.openlauncher/chromium/profile.
          Clear its cookies or history from the browser's own settings.
        </div>
      </section>

      <section className="card">
        <h3>Where things are</h3>
        <table className="paths">
          <tbody>
            <tr>
              <td>Version</td>
              <td><code>{info.version} (build {info.build})</code></td>
            </tr>
            <tr>
              <td>App data</td>
              <td><code>{info.baseDir}</code></td>
            </tr>
            {!win && (<>
            <tr>
              <td>Prefixes (compatdata)</td>
              <td><code>{info.prefixesDir}/&lt;game-id&gt;</code></td>
            </tr>
            <tr>
              <td>Prefixes by game name (links)</td>
              <td><code>{info.prefixesDir}/by-name/&lt;Game Name&gt;</code></td>
            </tr>
            <tr>
              <td>Proton builds</td>
              <td><code>{info.compatToolsDir}</code></td>
            </tr>
            </>)}
            <tr>
              <td>Downloads staging</td>
              <td><code>{info.downloadsDir}</code></td>
            </tr>
          </tbody>
        </table>
        <h3>Tools</h3>
        <ul className="tools">
          <li className={info.aria2Available ? "ok-text" : "warn"}>aria2 {info.aria2Available ? "bundled, running" : "missing (should be bundled next to the launcher)"}</li>
          {!win && <li className={info.umuAvailable ? "ok-text" : "muted"}>umu-launcher {info.umuAvailable ? "bundled (the system's copy is used when installed)" : "missing (should be bundled)"}</li>}
          {!win && <li className={info.gamescopeAvailable ? "ok-text" : "muted"}>gamescope {info.gamescopeAvailable ? "found" : "not installed (needed for the in-game overlay): sudo pacman -S gamescope"}</li>}
          <li className={info.sevenZipAvailable ? "ok-text" : "warn"}>7-Zip {info.sevenZipAvailable ? "bundled (zip, 7z, rar, split archives)" : "missing (should be bundled next to the launcher)"}</li>
        </ul>
      </section>
    </div>
  );
}
