import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, ProtonInstall, Runner, Settings, SystemInfo } from "../api";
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
              <td>App data</td>
              <td><code>{info.baseDir}</code></td>
            </tr>
            {!win && (<>
            <tr>
              <td>Prefixes (compatdata)</td>
              <td><code>{info.prefixesDir}/&lt;game-id&gt;</code></td>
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
          <li className={info.aria2Available ? "ok-text" : "warn"}>aria2 {info.aria2Available ? (win ? "bundled, running" : "running") : win ? "missing (should be bundled)" : "missing: sudo pacman -S aria2"}</li>
          {!win && <li className={info.umuAvailable ? "ok-text" : "muted"}>umu-launcher {info.umuAvailable ? "found" : "not installed (optional)"}</li>}
          <li className={info.unrarAvailable ? "ok-text" : "muted"}>unrar {info.unrarAvailable ? "found" : "not installed (needed for multi-part .rar)"}</li>
          <li className={info.sevenZipAvailable ? "ok-text" : "muted"}>7-Zip {info.sevenZipAvailable ? (win ? "bundled" : "found") : win ? "missing (should be bundled)" : "not installed (needed for split .001 archives): sudo pacman -S 7zip"}</li>
        </ul>
      </section>
    </div>
  );
}
