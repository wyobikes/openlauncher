import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { confirm } from "@tauri-apps/plugin-dialog";
import "../styles/proton.css";
import { api, ProtonInstall, ProtonRelease, Settings, SystemInfo, errorText, formatBytes } from "../api";

const FLAVORS = [
  { id: "ge" as const, label: "GE-Proton", blurb: "GloriousEggroll's Proton with extra fixes and codecs. A good default." },
  { id: "cachyos" as const, label: "Proton-CachyOS", blurb: "CachyOS's tuned build. Pick the x86_64_v3 file on modern CPUs." },
];

const SOURCE_LABEL: Record<string, string> = { app: "Open Launcher", steam: "Steam", system: "System" };
const NOT_REMOVABLE: Record<string, string> = {
  steam: "Steam manages this build",
  system: "Installed system-wide: remove it with your package manager",
};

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

  const active = FLAVORS.find((f) => f.id === flavor);
  const list = releases[flavor] ?? [];

  return (
    <div className="page proton">
      <header className="page-head">
        <h1>Proton</h1>
      </header>

      <div className="sec">
        <h2>Installed</h2>
        {installed.length === 0 && <p className="help">No Proton builds found. Download one below.</p>}
        {installed.length > 0 && (
          <div className="rows">
            {installed.map((p) => {
              const isDefault = settings.defaultProton === p.path;
              const source = SOURCE_LABEL[p.source] ?? p.source;
              return (
                <div key={p.path} className="lrow">
                  <div className="grow">
                    <div className="name">
                      <span>{p.name}</span>
                    </div>
                    <div className="meta">{p.path}</div>
                  </div>
                  <span className={isDefault ? "status fix ok" : "status fix"}>{isDefault ? `${source} default` : source}</span>
                  <button
                    className="sm fix"
                    disabled={!p.removable}
                    title={p.removable ? undefined : NOT_REMOVABLE[p.source] ?? "This build can't be removed from here"}
                    onClick={() => remove(p)}
                  >
                    Delete
                  </button>
                </div>
              );
            })}
          </div>
        )}
        <p className="help">
          New downloads go to <code>{info.compatToolsDir}</code>. Builds installed by Steam are found too, and are
          removed from Steam.
        </p>
      </div>

      <div className="sec">
        <h2>Available</h2>
        <div className="switchrow">
          {FLAVORS.map((f) => (
            <button
              key={f.id}
              className={flavor === f.id ? "sm fix main" : "sm fix quiet"}
              aria-pressed={flavor === f.id}
              onClick={() => setFlavor(f.id)}
            >
              {f.label}
            </button>
          ))}
          <span className="spacer" />
          <button className="sm fix" onClick={() => loadReleases(flavor, true)} disabled={loading}>
            Refresh
          </button>
        </div>
        {loading && <p className="help">Loading releases from GitHub…</p>}
        {error && <p className="help warn">{error}</p>}
        {list.length > 0 && (
          <div className="rows">
            {list.flatMap((r) =>
              r.assets.map((a) => {
                const meta = [
                  r.assets.length > 1 ? a.name : null,
                  r.publishedAt ? new Date(r.publishedAt).toLocaleDateString(undefined, { dateStyle: "medium" }) : null,
                  formatBytes(a.size),
                  a.checksumUrl ? "checksum verified on install" : null,
                ].filter(Boolean);
                return (
                  <div key={a.url} className="lrow">
                    <div className="grow">
                      <div className="name">
                        <span>{r.title}</span>
                      </div>
                      <div className="meta">{meta.join(" · ")}</div>
                    </div>
                    <span className="fix" aria-hidden="true" />
                    {a.installed ? (
                      <span className="status fix ok">Installed</span>
                    ) : queued.has(a.url) ? (
                      <span className="status fix" title="Queued, see Downloads">
                        Queued
                      </span>
                    ) : (
                      <button
                        className="sm fix main"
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
                );
              }),
            )}
          </div>
        )}
        <p className="help">{active?.blurb}</p>
      </div>
    </div>
  );
}
