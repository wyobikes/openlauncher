import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { confirm } from "@tauri-apps/plugin-dialog";
import { api, ProtonInstall, ProtonRelease, Settings, SystemInfo, errorText, formatBytes } from "../api";

const FLAVORS = [
  { id: "ge" as const, label: "GE-Proton", blurb: "GloriousEggroll's Proton with extra fixes and codecs. A good default." },
  { id: "cachyos" as const, label: "Proton-CachyOS", blurb: "CachyOS's tuned build. Pick the x86_64_v3 file on modern CPUs." },
];

export default function ProtonPage({
  settings,
  info,
  run,
  notify,
}: {
  settings: Settings;
  info: SystemInfo;
  run: (fn: () => Promise<unknown>) => Promise<void>;
  notify: (msg: string) => void;
}) {
  const [installed, setInstalled] = useState<ProtonInstall[]>([]);
  const [flavor, setFlavor] = useState<"ge" | "cachyos">("ge");
  const [releases, setReleases] = useState<Record<string, ProtonRelease[]>>({});
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [queued, setQueued] = useState<Set<string>>(new Set());

  const refreshInstalled = useCallback(() => api.listProton().then(setInstalled), []);

  const loadReleases = useCallback(
    async (f: "ge" | "cachyos", force = false) => {
      if (releases[f] && !force) return;
      setLoading(true);
      setError(null);
      try {
        const r = await api.protonReleases(f);
        setReleases((prev) => ({ ...prev, [f]: r }));
      } catch (e) {
        setError(errorText(e));
      } finally {
        setLoading(false);
      }
    },
    [releases],
  );

  useEffect(() => {
    refreshInstalled();
    const un = listen("proton-installed", () => {
      refreshInstalled();
      loadReleases(flavor, true);
    });
    return () => {
      un.then((f) => f());
    };
  }, [refreshInstalled, flavor, loadReleases]);

  useEffect(() => {
    loadReleases(flavor);
  }, [flavor, loadReleases]);

  const remove = async (p: ProtonInstall) => {
    const ok = await confirm(`Delete ${p.name}?\n${p.path}\n\nThis can't be undone.`, { title: "Delete Proton", kind: "warning" });
    if (!ok) return;
    run(async () => {
      await api.removeProton(p.path);
      await refreshInstalled();
      loadReleases(flavor, true);
    });
  };

  return (
    <div className="page">
      <header className="page-head">
        <h1>Proton</h1>
      </header>

      <section className="card">
        <h3>Installed</h3>
        {installed.length === 0 && <p className="muted">No Proton builds found. Download one below.</p>}
        <div className="list">
          {installed.map((p) => (
            <div key={p.path} className="list-row">
              <div>
                <div>
                  {p.name}
                  {settings.defaultProton === p.path && <span className="tag">default</span>}
                </div>
                <div className="small muted">{p.path}</div>
              </div>
              <span className="tag">{p.source}</span>
              {p.removable && (
                <button className="danger" onClick={() => remove(p)}>
                  Delete
                </button>
              )}
            </div>
          ))}
        </div>
        <p className="small muted">
          New downloads go to <code>{info.compatToolsDir}</code>. The app also finds builds in Steam's
          compatibilitytools.d and in /usr/share/steam/compatibilitytools.d.
        </p>
      </section>

      <section className="card">
        <div className="tabs">
          {FLAVORS.map((f) => (
            <button key={f.id} className={flavor === f.id ? "active" : ""} onClick={() => setFlavor(f.id)}>
              {f.label}
            </button>
          ))}
          <span className="spacer" />
          <button onClick={() => loadReleases(flavor, true)} disabled={loading}>
            Refresh
          </button>
        </div>
        <p className="small muted">{FLAVORS.find((f) => f.id === flavor)?.blurb}</p>
        {loading && <p className="muted">Loading releases from GitHub…</p>}
        {error && <p className="warn">{error}</p>}
        <div className="list">
          {(releases[flavor] ?? []).map((r) => (
            <div key={r.tag} className="release">
              <div className="release-head">
                <b>{r.title}</b>
                <span className="small muted">{r.publishedAt ? new Date(r.publishedAt).toLocaleDateString() : ""}</span>
              </div>
              {r.assets.map((a) => (
                <div key={a.url} className="list-row">
                  <div className="small">
                    {a.name} · {formatBytes(a.size)}
                    {a.checksumUrl && <span className="muted"> · checksum verified on install</span>}
                  </div>
                  {a.installed ? (
                    <span className="tag ok">Installed</span>
                  ) : queued.has(a.url) ? (
                    <span className="tag">Queued, see Downloads</span>
                  ) : (
                    <button
                      className="primary"
                      onClick={() =>
                        run(async () => {
                          await api.installProton(a.name, a.url, a.checksumUrl);
                          setQueued((q) => new Set(q).add(a.url));
                          notify(`Downloading ${a.name}…`);
                        })
                      }
                    >
                      Install
                    </button>
                  )}
                </div>
              ))}
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
