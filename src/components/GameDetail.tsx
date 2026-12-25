import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { api, ExeCandidate, Game, ProtonInstall, Runner, Settings, artSrc, formatDate, formatDuration } from "../api";
import { IdentifyPrompt, SteamSearchDialog } from "./IdentifyGame";
import SavesPanel from "./SavesPanel";
import ExePicker from "./ExePicker";
import Modal from "./Modal";
import Icon from "./Icon";

/** Common Steam-style launch options, offered as one-click inserts. */
const PRESETS: { label: string; text: string; hint: string }[] = [
  { label: "Proton log", text: "PROTON_LOG=1 %command%", hint: "Writes steam-<id>.log to your home folder" },
  { label: "MangoHud", text: "mangohud %command%", hint: "FPS / frametime overlay (needs mangohud)" },
  { label: "GameMode", text: "gamemoderun %command%", hint: "Feral GameMode CPU tweaks (needs gamemode)" },
  { label: "DXVK HUD", text: "DXVK_HUD=fps,devinfo %command%", hint: "DXVK's built-in overlay" },
  { label: "WineD3D", text: "PROTON_USE_WINED3D=1 %command%", hint: "Use OpenGL instead of DXVK (old games)" },
  { label: "Wayland", text: "PROTON_ENABLE_WAYLAND=1 %command%", hint: "Native Wayland (Proton 10+/GE)" },
  { label: "No esync/fsync", text: "PROTON_NO_ESYNC=1 PROTON_NO_FSYNC=1 %command%", hint: "Fix some hangs" },
  { label: "-dx11", text: "%command% -dx11", hint: "Ask the game to use DirectX 11" },
];

function mergePreset(current: string, preset: string): string {
  const cur = current.trim();
  if (!cur) return preset;
  const [presetPrefix, presetSuffix = ""] = preset.split("%command%");
  const hasToken = /%command%/i.test(cur);
  const [curPrefix, curSuffix = ""] = hasToken ? cur.split(/%command%/i) : ["", ` ${cur}`];
  return `${`${curPrefix.trim()} ${presetPrefix.trim()}`.trim()} %command% ${`${curSuffix.trim()} ${presetSuffix.trim()}`.trim()}`.trim();
}

export default function GameDetail({
  game,
  running,
  settings,
  windows,
  onBack,
  onChanged,
  run,
}: {
  game: Game;
  running: boolean;
  settings: Settings;
  windows: boolean;
  onBack: () => void;
  onChanged: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [tab, setTab] = useState<"console" | "properties" | "saves">("properties");
  const [log, setLog] = useState("");
  const logRef = useRef<HTMLPreElement>(null);

  const [name, setName] = useState(game.name);
  const [exe, setExe] = useState(game.executable);
  const [proton, setProton] = useState(game.proton ?? "");
  const [runner, setRunner] = useState<Runner | "">(game.runner ?? "");
  const [launchOptions, setLaunchOptions] = useState(game.launchOptions);
  const [umuId, setUmuId] = useState(game.umuId);
  const [debugLog, setDebugLog] = useState(game.debugLog);
  const [identifying, setIdentifying] = useState(false);
  const [candidates, setCandidates] = useState<ExeCandidate[]>([]);
  const [protons, setProtons] = useState<ProtonInstall[]>([]);
  const [removing, setRemoving] = useState(false);

  useEffect(() => {
    api.gameExecutables(game.id).then(setCandidates).catch(() => {});
    api.listProton().then(setProtons);
    api.gameLog(game.id).then(setLog);
    const un = listen<{ id: string; line: string }>("game-log", (e) => {
      if (e.payload.id === game.id) setLog((l) => (l + e.payload.line).slice(-400_000));
    });
    return () => {
      un.then((f) => f());
    };
  }, [game.id]);

  useEffect(() => {
    if (running) setTab("console");
  }, [running]);

  useEffect(() => {
    if (logRef.current) logRef.current.scrollTop = logRef.current.scrollHeight;
  }, [log, tab]);

  const dirty =
    name !== game.name ||
    exe !== game.executable ||
    proton !== (game.proton ?? "") ||
    runner !== (game.runner ?? "") ||
    launchOptions !== game.launchOptions ||
    umuId !== game.umuId ||
    debugLog !== game.debugLog;

  const save = () =>
    run(async () => {
      await api.updateGame({
        id: game.id,
        name,
        executable: exe,
        proton: proton || null,
        runner: runner || null,
        launchOptions,
        umuId,
        debugLog,
      });
      onChanged();
    });

  const runOther = async () => {
    const picked = await open({
      multiple: false,
      defaultPath: game.installDir,
      filters: [{ name: "Windows programs", extensions: ["exe", "EXE", "msi", "bat"] }],
    });
    if (typeof picked === "string") {
      setLog("");
      setTab("console");
      run(() => api.runInPrefix(game.id, picked));
    }
  };

  const defaultProtonName =
    protons.find((p) => p.path === settings.defaultProton)?.name ?? protons[0]?.name ?? "none installed";
  const effectiveRunner = runner || settings.defaultRunner;
  const isInstaller = candidates.find((c) => c.path === exe)?.installer;

  const hero = artSrc(game.art?.hero ?? game.art?.header);
  const logo = artSrc(game.art?.logo);

  return (
    <div className="page">
      {hero && (
        <div className="hero" style={{ backgroundImage: `url("${hero}")` }}>
          {logo && <img className="hero-logo" src={logo} alt="" />}
        </div>
      )}
      <header className="page-head">
        <button className="icon-btn" onClick={onBack} aria-label="Back to the library" title="Back to the library">
          <Icon name="back" />
        </button>
        <h1>{game.name}</h1>
        {running ? (
          <button className="danger big" onClick={() => run(() => api.stopGame(game.id))}>
            <Icon name="stop" /> Stop
          </button>
        ) : (
          <button
            className="primary big"
            onClick={() => {
              setLog("");
              run(() => api.launchGame(game.id));
            }}
          >
            <Icon name="play" /> Play
          </button>
        )}
      </header>

      <IdentifyPrompt game={game} onApplied={onChanged} />

      <div className="stats">
        <div className="stat">
          <span className="muted small">Play time</span>
          {formatDuration(game.playTimeSecs)}
        </div>
        <div className="stat">
          <span className="muted small">Last played</span>
          {formatDate(game.lastPlayed)}
        </div>
        {!windows && (
          <>
            <div className="stat">
              <span className="muted small">Runner</span>
              {effectiveRunner === "umu" ? "umu-launcher" : "Proton (direct)"}
            </div>
            <div className="stat">
              <span className="muted small">Proton</span>
              {protons.find((p) => p.path === proton)?.name ?? `Default (${defaultProtonName})`}
            </div>
          </>
        )}
      </div>

      {isInstaller && (
        <div className="notice">
          {windows ? (
            <>
              The selected executable looks like an installer. Press <b>Play</b> to run it and install the game, then
              pick the installed game's .exe below with <b>Browse…</b>.
            </>
          ) : (
            <>
              The selected executable looks like an installer. Press <b>Play</b> to run it inside this game's prefix,
              install the game, then pick the installed game's .exe below. It's usually under <code>pfx/drive_c</code>.
            </>
          )}
        </div>
      )}

      <div className="tabs">
        <button className={tab === "properties" ? "active" : ""} onClick={() => setTab("properties")}>
          Properties
        </button>
        <button className={tab === "saves" ? "active" : ""} onClick={() => setTab("saves")}>
          Saves
        </button>
        <button className={tab === "console" ? "active" : ""} onClick={() => setTab("console")}>
          Console
        </button>
      </div>

      {tab === "saves" ? (
        <SavesPanel game={game} settings={settings} onChanged={onChanged} run={run} />
      ) : tab === "console" ? (
        <pre className="console" ref={logRef}>
          {log || (windows ? "Nothing logged yet. Start the game to see what it prints here." : "Nothing logged yet. Start the game to see Proton's output here.")}
        </pre>
      ) : (
        <div className="form">
          <label className="field">
            <span>Name</span>
            <input value={name} onChange={(e) => setName(e.target.value)} />
          </label>

          <label className="field">
            <span>Executable</span>
            <ExePicker value={exe} onChange={setExe} candidates={candidates} baseDir={game.installDir} />
          </label>

          {!windows && (
          <div className="field-row">
            <label className="field">
              <span>Proton version</span>
              <select value={proton} onChange={(e) => setProton(e.target.value)}>
                <option value="">Default ({defaultProtonName})</option>
                {protons.map((p) => (
                  <option key={p.path} value={p.path}>
                    {p.name} · {p.source}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>Runner</span>
              <select value={runner} onChange={(e) => setRunner(e.target.value as Runner | "")}>
                <option value="">Default ({settings.defaultRunner === "umu" ? "umu-launcher" : "Proton direct"})</option>
                <option value="umu">umu-launcher (Steam Linux Runtime)</option>
                <option value="proton">Proton direct</option>
              </select>
            </label>
          </div>
          )}

          {!windows && (
          <label className="field">
            <span>Launch options</span>
            <textarea
              rows={2}
              value={launchOptions}
              placeholder={settings.defaultLaunchOptions || "e.g. PROTON_LOG=1 mangohud %command% -windowed"}
              onChange={(e) => setLaunchOptions(e.target.value)}
              spellCheck={false}
            />
            <div className="small muted">
              Works like Steam's launch options: <code>%command%</code> is replaced by the game command, so
              anything before it is a prefix or environment variable and anything after it goes to the game.
              Without <code>%command%</code>, the text is passed to the game as arguments.
              {!launchOptions && settings.defaultLaunchOptions && " The default from Settings is used while this is empty."}
            </div>
            <div className="chips">
              {PRESETS.map((p) => (
                <button key={p.label} className="chip" title={p.hint} onClick={() => setLaunchOptions((cur) => mergePreset(cur, p.text))}>
                  + {p.label}
                </button>
              ))}
            </div>
          </label>
          )}

          {!windows && (
          <label className="check">
            <input type="checkbox" checked={debugLog} onChange={(e) => setDebugLog(e.target.checked)} />
            <span>
              Write a detailed Proton log (PROTON_LOG=1). Use this when a game or installer fails without saying why.
              The log's location is printed at the end of the Console.
            </span>
          </label>
          )}

          {!windows && effectiveRunner === "umu" && (
            <label className="field">
              <span>umu Game ID (optional)</span>
              <input value={umuId} placeholder="0" onChange={(e) => setUmuId(e.target.value)} />
              <div className="small muted">
                Lets umu apply per-game protonfixes, e.g. <code>umu-1091500</code>. Look it up in the umu database.
                Leave empty for none.
              </div>
            </label>
          )}

          <div className="actions">
            <button className="primary" disabled={!dirty} onClick={save}>
              Save changes
            </button>
            <button onClick={() => run(() => api.openFolder(game.installDir))}>Open game folder</button>
            {!windows && <button onClick={() => run(() => api.openFolder(game.prefix))}>Open prefix (compatdata)</button>}
            <button onClick={() => setIdentifying(true)}>{game.steamAppId ? "Change Steam match…" : "Identify on Steam…"}</button>
            {game.steamAppId && (
              <button onClick={() => run(async () => { await api.steamClear(game.id); onChanged(); })}>Remove artwork</button>
            )}
            <button onClick={runOther} disabled={running}>
              {windows ? "Run another .exe…" : "Run another .exe in prefix…"}
            </button>
            <span className="spacer" />
            <button className="danger" onClick={() => setRemoving(true)}>
              Remove game
            </button>
          </div>
          {!windows && (
          <div className="small muted">
            Prefix: <code>{game.prefix}</code>
          </div>
          )}
        </div>
      )}

      {identifying && (
        <SteamSearchDialog
          initial={game.name}
          onClose={() => setIdentifying(false)}
          onPick={(r) =>
            run(async () => {
              await api.steamApply(game.id, r.appId, r.name);
              setIdentifying(false);
              onChanged();
            })
          }
        />
      )}
      {removing && <RemoveDialog windows={windows} game={game} onClose={() => setRemoving(false)} onRemoved={() => { onChanged(); onBack(); }} run={run} />}
    </div>
  );
}

function RemoveDialog({
  windows,
  game,
  onClose,
  onRemoved,
  run,
}: {
  windows: boolean;
  game: Game;
  onClose: () => void;
  onRemoved: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [deletePrefix, setDeletePrefix] = useState(false);
  return (
    <Modal
      title={`Remove ${game.name}?`}
      onClose={onClose}
      footer={
        <>
          <button onClick={onClose}>Cancel</button>
          <button
            className="danger"
            onClick={() =>
              run(async () => {
                await api.removeGame(game.id, deleteFiles, deletePrefix);
                onRemoved();
              })
            }
          >
            Remove
          </button>
        </>
      }
    >
      <p>This removes the game from the library.</p>
      <label className="check">
        <input type="checkbox" checked={deleteFiles} onChange={(e) => setDeleteFiles(e.target.checked)} />
        Also delete the game files in <code>{game.installDir}</code> (only allowed inside your library folder)
      </label>
      {!windows && (
      <label className="check">
        <input type="checkbox" checked={deletePrefix} onChange={(e) => setDeletePrefix(e.target.checked)} />
        Also delete the prefix. This deletes save games stored in the prefix.
      </label>
      )}
      {(deleteFiles || deletePrefix) && <p className="warn">Deleted files can't be recovered.</p>}
    </Modal>
  );
}
