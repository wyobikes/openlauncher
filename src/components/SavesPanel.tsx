import { useEffect, useState } from "react";
import { api, Game, SaveLocation, Settings, errorText, formatBytes } from "../api";

/** Which folders hold this game's saves, and whether to sync them between PCs. */
export default function SavesPanel({
  game,
  settings,
  onChanged,
  run,
}: {
  game: Game;
  settings: Settings;
  onChanged: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [locations, setLocations] = useState<SaveLocation[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set(game.savePaths));
  const [sync, setSync] = useState(game.syncSaves);

  useEffect(() => {
    api
      .detectSaves(game.id)
      .then((found) => {
        // Keep folders chosen earlier even if detection doesn't list them now.
        const extra = game.savePaths
          .filter((t) => !found.some((f) => f.token === t))
          .map<SaveLocation>((t) => ({ token: t, path: t, exists: true, size: 0, files: 0, source: "chosen" }));
        const all = [...found, ...extra];
        setLocations(all);
        if (game.savePaths.length === 0) {
          setChosen(new Set(all.filter((l) => l.exists && l.source === "manifest").map((l) => l.token)));
        }
      })
      .catch((e) => {
        setError(errorText(e));
        setLocations([]);
      });
  }, [game.id]);

  const dirty =
    sync !== game.syncSaves ||
    chosen.size !== game.savePaths.length ||
    game.savePaths.some((t) => !chosen.has(t));

  const toggle = (token: string) =>
    setChosen((prev) => {
      const next = new Set(prev);
      if (next.has(token)) next.delete(token);
      else next.add(token);
      return next;
    });

  const save = () =>
    run(async () => {
      await api.setSavePaths(game.id, [...chosen], sync);
      onChanged();
    });

  const display = (l: SaveLocation) => {
    const marker = "/pfx/drive_c/";
    const i = l.path.indexOf(marker);
    return i >= 0 ? `C:\\${l.path.slice(i + marker.length).split("/").join("\\")}` : l.path;
  };

  return (
    <div className="form">
      {!game.steamAppId && (
        <div className="notice">
          Identify this game on Steam (Properties → Identify on Steam…) so its save folder can be looked up in the
          Ludusavi save database. Until then, the launcher suggests folders that changed while you played.
        </div>
      )}
      {error && <div className="warn small">{error}</div>}
      {locations === null ? (
        <div className="muted">Looking up save locations…</div>
      ) : locations.length === 0 ? (
        <div className="muted">
          No save folders known yet. Play the game once and come back: folders that change while you play are listed
          here.
        </div>
      ) : (
        <div className="list">
          {locations.map((l) => (
            <label key={l.token} className="check save-row">
              <input type="checkbox" checked={chosen.has(l.token)} onChange={() => toggle(l.token)} />
              <span>
                <code>{display(l)}</code>
                <div className="small muted">
                  {l.source === "manifest" ? "From the save database" : l.source === "observed" ? "Changed while you played" : "Chosen earlier"}
                  {l.exists ? (l.files > 0 ? ` · ${l.files} files, ${formatBytes(l.size)}` : "") : " · doesn't exist yet (play once first)"}
                </div>
              </span>
            </label>
          ))}
        </div>
      )}

      <label className="check">
        <input type="checkbox" checked={sync} disabled={chosen.size === 0} onChange={(e) => setSync(e.target.checked)} />
        <span>
          Sync these saves between my PCs
          <div className="small muted">
            After you quit, the saves are copied to the shared sync folder. Before you play, newer saves from another PC are
            loaded, and your current ones are backed up first.
            {!settings.syncEnabled && " Sync is off in Settings, so for now this only keeps a local copy."}
          </div>
        </span>
      </label>

      <div className="actions">
        <button className="primary" disabled={!dirty} onClick={save}>
          Save selections
        </button>
        <button disabled={!game.syncSaves} onClick={() => run(() => api.pushSavesNow(game.id))}>
          Copy saves to sync folder now
        </button>
        <button onClick={() => run(() => api.openSaveBackups(game.id))}>Open save backups</button>
      </div>
      {game.savesSyncedAt && (
        <div className="small muted">Last synced {new Date(game.savesSyncedAt * 1000).toLocaleString()}</div>
      )}
    </div>
  );
}
