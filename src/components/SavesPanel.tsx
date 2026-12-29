import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, Game, SaveLocation, Settings, errorText, formatBytes } from "../api";
import { ago } from "./GameDetail";

/**
 * Which folders hold this game's saves, and whether to sync them between PCs.
 *
 * Three views. When a location is known (from the save database, picked by hand, or ticked
 * earlier) it is listed with a tick box. When none is, the panel asks which of two things the
 * user wants: "I know where my saves are" (pick the folder) or "Help me find them". The
 * second opens the folders that changed during play, most recent first, each with its newest
 * files as a hint.
 */
export default function SavesPanel({
  game,
  settings,
  windows,
  onChanged,
  onIdentify,
  run,
}: {
  game: Game;
  settings: Settings;
  windows: boolean;
  onChanged: () => void;
  /** Opens the "match on Steam" dialog. */
  onIdentify: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [locations, setLocations] = useState<SaveLocation[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set(game.savePaths));
  const [sync, setSync] = useState(game.syncSaves);
  const [finding, setFinding] = useState(false);

  const load = (saved: string[]) =>
    api
      .detectSaves(game.id)
      .then((found) => {
        setError(null);
        setLocations(found);
        // Nothing chosen yet: start with what the save database is sure of.
        if (saved.length === 0) {
          setChosen(new Set(found.filter((l) => l.exists && l.source === "manifest").map((l) => l.token)));
        }
      })
      .catch((e) => {
        setError(errorText(e));
        setLocations([]);
      });

  useEffect(() => {
    load(game.savePaths);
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

  const chooseFolder = async () => {
    const picked = await open({ directory: true, multiple: false, defaultPath: windows ? undefined : game.prefix });
    if (typeof picked !== "string") return;
    run(async () => {
      const updated = await api.addSaveFolder(game.id, picked);
      setChosen(new Set(updated.savePaths));
      setFinding(false);
      await load(updated.savePaths);
      onChanged();
    });
  };

  // Shown as Windows paths, the way the game itself sees them.
  const display = (l: SaveLocation) => {
    const marker = "/pfx/drive_c/";
    const i = l.path.indexOf(marker);
    return i >= 0 ? `C:\\${l.path.slice(i + marker.length).split("/").join("\\")}` : l.path;
  };
  const size = (l: SaveLocation) =>
    l.exists ? (l.files > 0 ? `${l.files} file${l.files === 1 ? "" : "s"}, ${formatBytes(l.size)}` : "Empty") : "Doesn't exist yet (play once first)";
  const sourceText = (l: SaveLocation) =>
    l.source === "manifest" ? "From the save database" : l.source === "observed" ? "Changed while you played" : "Chosen by you";

  if (locations === null) return <div className="help mid">Looking up save locations…</div>;

  // A folder counts as known once the database lists it, it was picked by hand, or it is ticked.
  const known = locations.filter((l) => l.source !== "observed" || game.savePaths.includes(l.token));
  const guesses = locations.filter((l) => l.source === "observed" && !game.savePaths.includes(l.token));
  const view = finding ? "finding" : known.length > 0 ? "found" : "missing";

  const pick = (l: SaveLocation) => (
    <label className="pick">
      <input type="checkbox" checked={chosen.has(l.token)} onChange={() => toggle(l.token)} />
      <code title={display(l)}>{display(l)}</code>
    </label>
  );

  return (
    <div className="saves grid2">
      {error && <div className="notice warn wide">{error}</div>}

      {view === "found" &&
        known.map((l) => (
          <div key={l.token} className={`field${known.length === 1 ? " wide" : ""}`}>
            <span>{l.token.startsWith("game:") ? "In the game's folder" : windows ? "Save location" : "Prefix save location"}</span>
            {pick(l)}
            <span className="note">
              {sourceText(l)} · {size(l)}
            </span>
          </div>
        ))}

      {view === "missing" && (
        <>
          <div className="field">
            <span>I know where my saves are</span>
            <div className="ask col">
              <p className="note">Point the launcher at the folder that holds this game's saves.</p>
              <div className="btn-row">
                <button onClick={chooseFolder}>Choose folder…</button>
              </div>
            </div>
          </div>
          <div className="field">
            <span>Help me find them</span>
            <div className="ask col">
              <p className="note">
                {guesses.length > 0
                  ? "See which folders changed the last time you played."
                  : "Play the game once: folders that change while you play are listed here afterwards."}
                {!game.steamAppId && " Or match the game on Steam to look it up in the save database."}
              </p>
              <div className="btn-row">
                <button disabled={guesses.length === 0} onClick={() => setFinding(true)}>
                  Show changed folders
                </button>
                {!game.steamAppId && <button onClick={onIdentify}>Identify on Steam…</button>}
              </div>
            </div>
          </div>
        </>
      )}

      {view === "finding" && (
        <>
          {guesses.map((l) => (
            <div key={l.token} className="field">
              <span>{l.lastChanged ? `Changed ${ago(l.lastChanged)}` : "Not changed yet"}</span>
              {pick(l)}
              {l.recent.length > 0 && (
                <ul className="recent">
                  {l.recent.slice(0, 2).map((f) => (
                    <li key={f.name}>
                      <code>{f.name}</code>
                      <span>{ago(f.modified)}</span>
                    </li>
                  ))}
                </ul>
              )}
              <span className="note">{size(l)}</span>
            </div>
          ))}
          <div className="field">
            <span>None of these?</span>
            <div className="ask col">
              <p className="note">
                These folders changed during your last session, most recent first. Tick the one that holds your saves.
              </p>
              <div className="btn-row">
                <button onClick={chooseFolder}>Choose folder…</button>
                <button onClick={() => setFinding(false)}>Back</button>
              </div>
            </div>
          </div>
        </>
      )}

      <div className="field wide">
        <span>Sync with devices</span>
        <label className="pick">
          <input type="checkbox" checked={sync} disabled={chosen.size === 0} onChange={(e) => setSync(e.target.checked)} />
          <span>Sync these saves between my PCs</span>
          <span className="end note">
            {!settings.syncEnabled
              ? "Sync is off in Settings: this keeps a local copy for now"
              : game.savesSyncedAt
                ? `Last synced ${ago(game.savesSyncedAt)}`
                : ""}
          </span>
        </label>
        <span className="note">
          After you quit, the saves are copied to the shared sync folder. Before you play, newer saves from another PC are
          loaded, and your current ones are backed up first.
        </span>
      </div>

      <div className="actions wide">
        <button disabled={!dirty} onClick={save}>
          Save selections
        </button>
        <button disabled={!game.syncSaves} onClick={() => run(() => api.pushSavesNow(game.id))}>
          Send saves now
        </button>
        {view === "found" && guesses.length > 0 && <button onClick={() => setFinding(true)}>Other changed folders…</button>}
        {view === "found" && <button onClick={chooseFolder}>Add a folder…</button>}
        <span className="spacer" />
        <button onClick={() => run(() => api.openSaveBackups(game.id))}>Open backups</button>
      </div>
    </div>
  );
}
