import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, Game, Settings, artSrc, formatDate, formatDuration } from "../api";
import GameDetail from "../components/GameDetail";
import Modal from "../components/Modal";
import "../styles/library.css";

export default function LibraryPage({
  homeToken,
  windows,
  games,
  running,
  settings,
  readyCount,
  onChanged,
  onGoDownloads,
  onFocusGame,
  run,
}: {
  homeToken: number;
  windows: boolean;
  games: Game[];
  running: Set<string>;
  settings: Settings;
  readyCount: number;
  onChanged: () => void;
  onGoDownloads: () => void;
  /** Tells the app which game page is open, so its artwork goes behind the window. */
  onFocusGame: (id: string | null) => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  useEffect(() => setSelected(null), [homeToken]);
  const [filter, setFilter] = useState("");
  const [adding, setAdding] = useState(false);

  const game = games.find((g) => g.id === selected);
  useEffect(() => {
    onFocusGame(game?.id ?? null);
    return () => onFocusGame(null);
  }, [game?.id]);

  const byRecent = [...games].sort((a, b) => (b.lastPlayed ?? b.added) - (a.lastPlayed ?? a.added));
  if (game) {
    return (
      <GameDetail
        key={`${game.id}-${game.steamAppId ?? ""}-${game.name}`}
        game={game}
        games={byRecent}
        onOpen={setSelected}
        running={running.has(game.id)}
        settings={settings}
        windows={windows}
        onBack={() => setSelected(null)}
        onChanged={onChanged}
        run={run}
      />
    );
  }

  const shown = byRecent.filter((g) => g.name.toLowerCase().includes(filter.toLowerCase()));

  return (
    <div className="page wide">
      <header className="page-head">
        <h1>Library</h1>
        <input className="search" placeholder="Search games" value={filter} onChange={(e) => setFilter(e.target.value)} />
        <button className="main" onClick={() => setAdding(true)}>
          Add game
        </button>
      </header>

      {readyCount > 0 && (
        <div className="notice clickable" onClick={onGoDownloads}>
          {readyCount} download{readyCount > 1 ? "s are" : " is"} ready to add to your library →
        </div>
      )}

      {games.length === 0 ? (
        <div className="empty">
          <p>No games yet.</p>
          <p className="muted">
            Add a game you already have with <b>Add game</b>, or download one in the <b>Browser</b>. Downloads are
            extracted into <code>{settings.libraryPath}</code>.
          </p>
        </div>
      ) : (
        <div className="lib-grid">
          {shown.map((g) => (
            <div key={g.id} className="tile">
              <button className="tile-open" aria-label={`${g.name}: open game page`} onClick={() => setSelected(g.id)}>
                {g.art?.portrait ? (
                  <img src={artSrc(g.art.portrait)} alt="" loading="lazy" />
                ) : (
                  <span className="tile-blank">
                    {g.name.slice(0, 2).toUpperCase()}
                    {!g.steamAppId && <span className="tag">Identify</span>}
                  </span>
                )}
              </button>
              <b title={g.name}>{g.name}</b>
              <span className="note">
                {running.has(g.id) ? "Running" : g.lastPlayed ? `${formatDuration(g.playTimeSecs)} · ${formatDate(g.lastPlayed)}` : "Never played"}
              </span>
              <button
                className="sm tile-play"
                onClick={() => run(() => (running.has(g.id) ? api.stopGame(g.id) : api.launchGame(g.id)))}
              >
                {running.has(g.id) ? "Stop" : "Play"}
              </button>
            </div>
          ))}
        </div>
      )}

      {adding && (
        <AddGameDialog
          windows={windows}
          onClose={() => setAdding(false)}
          onAdded={(g) => {
            setAdding(false);
            onChanged();
            setSelected(g.id);
          }}
          run={run}
        />
      )}
    </div>
  );
}

function AddGameDialog({
  windows,
  onClose,
  onAdded,
  run,
}: {
  windows: boolean;
  onClose: () => void;
  onAdded: (g: Game) => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [name, setName] = useState("");
  const [exe, setExe] = useState("");

  const browse = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "Windows programs", extensions: ["exe", "EXE", "bat", "msi"] }],
    });
    if (typeof picked === "string") {
      setExe(picked);
      if (!name) {
        const parts = picked.split("/");
        setName(parts[parts.length - 2] ?? "");
      }
    }
  };

  return (
    <Modal
      title="Add a game"
      onClose={onClose}
      footer={
        <>
          <button onClick={onClose}>Cancel</button>
          <button
            className="main"
            disabled={!exe}
            onClick={() => run(async () => onAdded(await api.addGame(name, exe)))}
          >
            Add
          </button>
        </>
      }
    >
      <label className="field">
        <span>Executable</span>
        <div className="row">
          <input value={exe} onChange={(e) => setExe(e.target.value)} placeholder="/path/to/Game.exe" />
          <button onClick={browse}>Browse…</button>
        </div>
      </label>
      <label className="field">
        <span>Name</span>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Game name" />
      </label>
      <p className="small muted">The game stays where it is.{!windows && " It gets its own Proton prefix in ~/.openlauncher/prefixes."}</p>
    </Modal>
  );
}
