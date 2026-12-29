import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import "../styles/settings.css";
import { api, OverlayCorner, OverlayLevel, ProtonInstall, Runner, Settings, SystemInfo } from "../api";
import DebridSettings from "../components/DebridSettings";

export default function SettingsPage({
  settings,
  info,
  onSaved,
  run,
  section,
}: {
  /** A section to scroll to on arrival ("sync"), when another page sent the user here. */
  section?: string | null;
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
  useEffect(() => {
    if (section) document.getElementById(`settings-${section}`)?.scrollIntoView({ block: "start" });
  }, [section]);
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

  const gamescopeMissing = !win && !info.gamescopeAvailable;

  return (
    <div className="page settings">
      <header className="page-head">
        <h1>Settings</h1>
        <button className="main" disabled={!dirty} onClick={() => run(async () => onSaved(await api.saveSettings(s)))}>
          Save
        </button>
      </header>

      <div className="sec">
        <h2>Library</h2>
        <div className="inline">
          <label className="field">
            <span>Library folder</span>
            <input value={s.libraryPath} onChange={(e) => set("libraryPath", e.target.value)} />
          </label>
          <button onClick={pickLibrary}>Browse…</button>
          <button onClick={() => run(() => api.openFolder(s.libraryPath))}>Open</button>
        </div>
        <p className="help">Downloaded games are extracted here. Existing games aren't moved.</p>
      </div>

      {/* Everything here is about Proton; a Windows game simply runs. */}
      {!win && (
        <div className="sec">
          <h2>Running games</h2>
          <div className="grid2">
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
              <span className="note">Used by games set to "Default".</span>
            </label>
            <label className="field">
              <span>Default runner</span>
              <select value={s.defaultRunner} onChange={(e) => set("defaultRunner", e.target.value as Runner)}>
                <option value="umu" disabled={!info.umuAvailable}>
                  umu-launcher {info.umuAvailable ? "" : "(not installed)"}
                </option>
                <option value="proton">Proton direct</option>
              </select>
              <span className="note">umu-launcher runs Proton inside the Steam Linux Runtime.</span>
            </label>
            <label className="field wide">
              <span>Default launch options</span>
              <input
                value={s.defaultLaunchOptions}
                onChange={(e) => set("defaultLaunchOptions", e.target.value)}
                placeholder="e.g. gamemoderun %command%"
                spellCheck={false}
              />
              <span className="note">Used for games that have no launch options of their own.</span>
            </label>
          </div>
        </div>
      )}

      <div className="sec">
        <h2>In-game overlay</h2>
        <div className="grid2">
          <div className="field">
            <span>Statistics</span>
            <label className="pick">
              <input type="checkbox" checked={s.overlay.showStats} onChange={(e) => setOverlay({ showStats: e.target.checked })} />
              <span>Show statistics while a game runs</span>
            </label>
            {gamescopeMissing ? (
              <span className="note warn">
                Needs gamescope, which is not installed: sudo pacman -S gamescope (Arch) or sudo apt install gamescope
                (Debian, Ubuntu).
              </span>
            ) : (
              <span className="note">FPS, CPU and GPU load and temperature, memory.</span>
            )}
          </div>
          <div className="field">
            <span>Guide button menu</span>
            <label className="pick">
              <input type="checkbox" checked={s.overlay.guideMenu} onChange={(e) => setOverlay({ guideMenu: e.target.checked })} />
              <span>Open a menu with the Guide button (experimental)</span>
            </label>
            <span className="note">Off by default: some games do not hand input back cleanly.</span>
          </div>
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
              <option value="full">FPS, CPU + temperature, GPU + temperature, VRAM, RAM</option>
              <option value="standard">FPS, CPU, GPU, RAM</option>
              <option value="fps">FPS</option>
            </select>
          </label>
          {win && (
            <div className="field">
              <span>While the menu is open</span>
              <label className="pick">
                <input
                  type="checkbox"
                  checked={s.overlay.pauseGame}
                  disabled={!s.overlay.guideMenu}
                  onChange={(e) => setOverlay({ pauseGame: e.target.checked })}
                />
                <span>Pause the game</span>
              </label>
              <span className="note">Suspends the game until you close the menu.</span>
            </div>
          )}
          {win && (
            <div className="field">
              <span>FPS counter</span>
              <div className="btn-row">
                <button
                  onClick={() =>
                    run(async () => {
                      setFpsNote(await api.overlayAllowFps());
                    })
                  }
                >
                  Allow FPS counter
                </button>
              </div>
              {fpsNote ? (
                <span className="note ok">{fpsNote}</span>
              ) : (
                <span className="note">PresentMon needs the Performance Log Users group.</span>
              )}
            </div>
          )}
        </div>
        <p className="help">
          The statistics sit on top of the game and never take the mouse, keyboard or controller from it. The menu lets
          you return to the game, return to the desktop, or change the statistics.
        </p>
      </div>

      <div className="sec">
        <h2>Downloads</h2>
        <div className="grid2">
          <div className="field">
            <span>Browser downloads</span>
            <label className="pick">
              <input
                type="checkbox"
                checked={s.sendBrowserDownloadsToAria2}
                onChange={(e) => set("sendBrowserDownloadsToAria2", e.target.checked)}
              />
              <span>Use the fast downloader (aria2)</span>
            </label>
            <span className="note">Several connections, pause and resume, with the site's cookies.</span>
          </div>
          <div className="field">
            <span>After extracting</span>
            <label className="pick">
              <input
                type="checkbox"
                checked={s.deleteArchiveAfterExtract}
                onChange={(e) => set("deleteArchiveAfterExtract", e.target.checked)}
              />
              <span>Delete the archive</span>
            </label>
            <span className="note">Only when extraction succeeded.</span>
          </div>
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
      </div>

      {/* The id is how other pages send the user straight to this section. */}
      <div className="sec" id="settings-sync">
        <h2>Device sync</h2>
        <div className="grid2">
          <div className="field wide">
            <span>Device sync</span>
            <label className="pick">
              <input type="checkbox" checked={s.syncEnabled} onChange={(e) => set("syncEnabled", e.target.checked)} />
              <span>Sync saves and copy games between my PCs</span>
            </label>
            <span className="note">Over your home network only. Pair your PCs on the Devices page.</span>
          </div>
          <label className="field">
            <span>This PC's name</span>
            <input value={s.deviceName} onChange={(e) => set("deviceName", e.target.value)} spellCheck={false} />
          </label>
          <label className="field">
            <span>Port</span>
            <input
              type="number"
              min={1024}
              max={65535}
              value={s.syncPort}
              onChange={(e) => set("syncPort", Number(e.target.value) || 0)}
            />
          </label>
        </div>
      </div>

      <div className="sec">
        <h2>Debrid service</h2>
        <div className="grid2">
          <DebridSettings onChanged={reloadSettings} />
          <div className="field">
            <span>Magnet links</span>
            <label className="pick">
              <input type="checkbox" checked={s.debridForMagnets} onChange={(e) => set("debridForMagnets", e.target.checked)} />
              <span>Send to the debrid service</span>
            </label>
            <span className="note">When off, they're torrented locally with aria2.</span>
          </div>
          <div className="field">
            <span>File hosters</span>
            <label className="pick">
              <input type="checkbox" checked={s.debridForHosters} onChange={(e) => set("debridForHosters", e.target.checked)} />
              <span>Send supported hoster links through debrid</span>
            </label>
            <span className="note">1fichier, Mega, Rapidgator and others.</span>
          </div>
        </div>
        <p className="help">
          Real-Debrid and TorBox download torrents and hoster files on their own servers, so links come down at full
          speed over HTTPS. Tokens are stored only on this computer.
        </p>
      </div>

      <div className="sec">
        <h2>Browser and appearance</h2>
        <div className="grid2">
          <label className="field">
            <span>Home page</span>
            <input value={s.browserHome} onChange={(e) => set("browserHome", e.target.value)} />
          </label>
          <label className="field">
            <span>Theme</span>
            <select value={s.theme ?? "light"} onChange={(e) => set("theme", e.target.value as Settings["theme"])}>
              <option value="light">Light (default)</option>
              <option value="dark">Dark</option>
            </select>
            <span className="note">
              Light shows blurred game artwork behind the window. Dark is black with a glow around the game banner.
            </span>
          </label>
        </div>
      </div>

      <div className="sec">
        <h2>Where things are</h2>
        <dl className="kv">
          <dt>Version</dt>
          <dd><code>{info.version} (build {info.build})</code></dd>
          <dt>App data</dt>
          <dd><code>{info.baseDir}</code></dd>
          {!win && (
            <>
              <dt>Prefixes</dt>
              <dd><code>{info.prefixesDir}/&lt;game-id&gt;</code></dd>
              <dt>Prefixes by game name</dt>
              <dd><code>{info.prefixesDir}/by-name/&lt;Game Name&gt;</code></dd>
              <dt>Proton builds</dt>
              <dd><code>{info.compatToolsDir}</code></dd>
            </>
          )}
          <dt>Downloads staging</dt>
          <dd><code>{info.downloadsDir}</code></dd>
        </dl>
        <div className="tools">
          <span
            className={info.aria2Available ? "tag ok" : "tag"}
            title={info.aria2Available ? undefined : "Should be bundled next to the launcher"}
          >
            aria2 {info.aria2Available ? "bundled, running" : "missing"}
          </span>
          {!win && (
            <span
              className={info.umuAvailable ? "tag ok" : "tag"}
              title={info.umuAvailable ? "The system's copy is used when installed" : "Should be bundled"}
            >
              umu-launcher {info.umuAvailable ? "bundled" : "missing"}
            </span>
          )}
          {!win && (
            <span
              className={info.gamescopeAvailable ? "tag ok" : "tag"}
              title={info.gamescopeAvailable ? undefined : "Needed for the in-game overlay: sudo pacman -S gamescope"}
            >
              gamescope {info.gamescopeAvailable ? "found" : "not installed"}
            </span>
          )}
          <span
            className={info.sevenZipAvailable ? "tag ok" : "tag"}
            title={info.sevenZipAvailable ? "zip, 7z, rar, split archives" : "Should be bundled next to the launcher"}
          >
            7-Zip {info.sevenZipAvailable ? "bundled" : "missing"}
          </span>
        </div>
      </div>

      {info.devServer && (
        <div className="sec">
          <h2>Developer build</h2>
          <p className="help">
            This build runs a diagnostics server so a coding assistant on another computer of your network can read
            the launcher's logs and see what the in-game overlay knows. It is read-only: it cannot change settings,
            start programs or read files outside the log folder, and every request needs the token below. It speaks
            plain HTTP, so use it on a network you trust. Windows may ask once to allow it through the firewall;
            allow private networks.
          </p>
          {info.devServer.problem ? (
            <p className="help warn">Not running: {info.devServer.problem}</p>
          ) : (
            <p className="help">Listening at <code>{info.devServer.url}</code></p>
          )}
          <p className="help">On the computer where Claude Code runs, connect it with this command (it contains the token):</p>
          <pre className="devcmd">{info.devServer.command}</pre>
          <div className="btn-row">
            <button onClick={() => navigator.clipboard?.writeText(info.devServer!.command)}>Copy command</button>
          </div>
        </div>
      )}
    </div>
  );
}
