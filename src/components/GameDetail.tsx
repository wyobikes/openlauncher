import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { api, ExeCandidate, Game, ProtonInstall, Runner, Settings, artSrc, formatDate, formatDuration } from "../api";
import { IdentifyPrompt, SteamSearchDialog } from "./IdentifyGame";
import SavesPanel from "./SavesPanel";
import ExePicker from "./ExePicker";
import Modal from "./Modal";
import Icon from "./Icon";
import "../styles/game.css";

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

/** "2 minutes ago", for times that just happened; a date for older ones. */
export function ago(secs: number | null): string {
  if (!secs) return "never";
  const d = Math.max(0, Date.now() / 1000 - secs);
  if (d < 90) return "just now";
  if (d < 3600) return `${Math.round(d / 60)} minutes ago`;
  if (d < 5400) return "an hour ago";
  if (d < 86400) return `${Math.round(d / 3600)} hours ago`;
  if (d < 172800) return "yesterday";
  if (d < 14 * 86400) return `${Math.round(d / 86400)} days ago`;
  return formatDate(secs);
}

type Tab = "about" | "properties" | "saves" | "console";

export default function GameDetail({
  game,
  games,
  running,
  settings,
  windows,
  onBack,
  onOpen,
  onChanged,
  run,
}: {
  game: Game;
  /** The whole library, in the order the Library page shows it, for the strip at the bottom. */
  games: Game[];
  running: boolean;
  settings: Settings;
  windows: boolean;
  onBack: () => void;
  onOpen: (id: string) => void;
  onChanged: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [tab, setTab] = useState<Tab>("about");
  const [log, setLog] = useState("");
  const logRef = useRef<HTMLPreElement>(null);
  // The console follows new output unless the user has scrolled up to read.
  const [following, setFollowing] = useState(true);
  const [advanced, setAdvanced] = useState(false);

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

  // Games matched before descriptions were kept get theirs the first time the page opens.
  useEffect(() => {
    if (game.steamAppId && !game.info) api.steamInfo(game.id).then(onChanged).catch(() => {});
  }, [game.id, game.steamAppId]);

  useEffect(() => {
    if (running) setTab("console");
  }, [running]);

  useEffect(() => {
    if (following && logRef.current) logRef.current.scrollTop = logRef.current.scrollHeight;
  }, [log, tab, following]);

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
  const lines = log ? log.replace(/\n$/, "").split("\n").length : 0;

  const steamButtons = (
    <>
      <button onClick={() => setIdentifying(true)}>{game.steamAppId ? "Change Steam match…" : "Identify on Steam…"}</button>
      {game.steamAppId && (
        <button onClick={() => run(async () => { await api.steamClear(game.id); onChanged(); })}>Remove artwork</button>
      )}
    </>
  );

  return (
    <div className="page wide game">
      <div className={`banner${hero ? "" : " plain"}`} style={hero ? { backgroundImage: `url("${hero}")` } : undefined}>
        <button className="icon-btn banner-back" onClick={onBack} aria-label="Back to the library" title="Back to the library">
          <Icon name="back" />
        </button>
        <div className="banner-foot">
          <h1>{game.name}</h1>
          <dl className="facts">
            <div>
              <dt>Play time</dt>
              <dd>{formatDuration(game.playTimeSecs)}</dd>
            </div>
            <div>
              <dt>Last played</dt>
              <dd>{formatDate(game.lastPlayed)}</dd>
            </div>
          </dl>
          <span className="spacer" />
          {running ? (
            <button className="big" onClick={() => run(() => api.stopGame(game.id))}>
              Stop
            </button>
          ) : (
            <button
              className="big"
              onClick={() => {
                setLog("");
                setFollowing(true);
                run(() => api.launchGame(game.id));
              }}
            >
              Play
            </button>
          )}
        </div>
      </div>

      <section className="panel" aria-label="Game details">
        <div className="tabs" role="tablist">
          {(["about", "properties", "saves", "console"] as Tab[]).map((t) => (
            <button key={t} role="tab" aria-selected={tab === t} className={tab === t ? "active" : ""} onClick={() => setTab(t)}>
              {t[0].toUpperCase() + t.slice(1)}
            </button>
          ))}
        </div>

        <div className="bodies">
          {tab === "about" ? (
            <div className="about-body">
              <IdentifyPrompt game={game} onApplied={onChanged} />
              {isInstaller && (
                <div className="notice">
                  {windows ? (
                    <>
                      The selected executable looks like an installer. Press <b>Play</b> to run it and install the game,
                      then pick the installed game's .exe in <b>Properties</b>.
                    </>
                  ) : (
                    <>
                      The selected executable looks like an installer. Press <b>Play</b> to run it inside this game's
                      prefix, install the game, then pick the installed game's .exe in <b>Properties</b>. It's usually
                      under <code>pfx/drive_c</code>.
                    </>
                  )}
                </div>
              )}
              {game.info?.description ? (
                <p>{game.info.description}</p>
              ) : (
                <p className="muted">
                  {game.steamAppId
                    ? "No description yet."
                    : "Match this game on Steam to show its description, artwork and save locations here."}
                </p>
              )}
              {game.info && (
                <dl className="facts">
                  {game.info.developers.length > 0 && (
                    <div>
                      <dt>Developer</dt>
                      <dd>{game.info.developers.join(", ")}</dd>
                    </div>
                  )}
                  {game.info.releaseDate && (
                    <div>
                      <dt>Released</dt>
                      <dd>{game.info.releaseDate}</dd>
                    </div>
                  )}
                  {game.info.genres.length > 0 && (
                    <div>
                      <dt>Genre</dt>
                      <dd>{game.info.genres.join(", ")}</dd>
                    </div>
                  )}
                </dl>
              )}
            </div>
          ) : tab === "saves" ? (
            <SavesPanel game={game} settings={settings} windows={windows} onChanged={onChanged} onIdentify={() => setIdentifying(true)} run={run} />
          ) : tab === "console" ? (
            <div className="conwrap">
              <pre
                className="console"
                ref={logRef}
                tabIndex={0}
                onScroll={(e) => {
                  const el = e.currentTarget;
                  setFollowing(el.scrollHeight - el.scrollTop - el.clientHeight < 24);
                }}
              >
                {log || (windows ? "Nothing logged yet. Start the game to see what it prints here." : "Nothing logged yet. Start the game to see Proton's output here.")}
              </pre>
              <div className="actions">
                <span className="note">
                  {lines > 0 && `${lines} line${lines === 1 ? "" : "s"}`}
                  {lines > 0 && !following && " · scrolled up; new output keeps arriving below"}
                </span>
                <span className="spacer" />
                {!following && (
                  <button className="sm" onClick={() => setFollowing(true)}>
                    Jump to latest
                  </button>
                )}
                <button className="sm" disabled={!log} onClick={() => run(() => navigator.clipboard.writeText(log))}>
                  Copy all
                </button>
              </div>
            </div>
          ) : (
            <div className="props grid2">
              <label className="field">
                <span>Name</span>
                <input value={name} onChange={(e) => setName(e.target.value)} />
              </label>
              <label className="field">
                <span>Executable</span>
                <ExePicker value={exe} onChange={setExe} candidates={candidates} baseDir={game.installDir} />
              </label>

              {!windows && (
                <>
                  <label className="field">
                    <span>Runner</span>
                    <select value={runner} onChange={(e) => setRunner(e.target.value as Runner | "")}>
                      <option value="">Default ({settings.defaultRunner === "umu" ? "umu-launcher" : "Proton direct"})</option>
                      <option value="umu">umu-launcher (Steam Linux Runtime)</option>
                      <option value="proton">Proton direct</option>
                    </select>
                  </label>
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
                  <label className="field wide">
                    <span>Launch options</span>
                    <input
                      value={launchOptions}
                      placeholder={settings.defaultLaunchOptions || "e.g. PROTON_LOG=1 mangohud %command% -windowed"}
                      onChange={(e) => setLaunchOptions(e.target.value)}
                      spellCheck={false}
                    />
                  </label>
                </>
              )}

              {!windows && advanced && (
                <div className="advanced wide grid2" id="game-advanced">
                  <div className="field wide">
                    <span>Add to launch options</span>
                    <div className="btn-row">
                      {PRESETS.map((p) => (
                        <button key={p.label} className="sm" title={p.hint} onClick={() => setLaunchOptions((cur) => mergePreset(cur, p.text))}>
                          {p.label}
                        </button>
                      ))}
                    </div>
                    <span className="note">
                      Works like Steam's launch options: <code>%command%</code> is replaced by the game command, so
                      anything before it is a prefix or environment variable and anything after it goes to the game.
                      Without <code>%command%</code>, the text is passed to the game as arguments.
                      {!launchOptions && settings.defaultLaunchOptions && " The default from Settings is used while this is empty."}
                    </span>
                  </div>
                  {effectiveRunner === "umu" ? (
                    <label className="field">
                      <span>umu Game ID (optional)</span>
                      <input value={umuId} placeholder="0" onChange={(e) => setUmuId(e.target.value)} />
                      <span className="note">
                        Lets umu apply per-game protonfixes, e.g. <code>umu-1091500</code>. Leave empty for none.
                      </span>
                    </label>
                  ) : (
                    <div className="field">
                      <span>umu Game ID</span>
                      <span className="note">Only used with the umu-launcher runner.</span>
                    </div>
                  )}
                  <div className="field">
                    <span>Proton log</span>
                    <label className="pick">
                      <input type="checkbox" checked={debugLog} onChange={(e) => setDebugLog(e.target.checked)} />
                      <span>Write a detailed log (PROTON_LOG=1)</span>
                    </label>
                    <span className="note">For when a game or installer fails without saying why. The log's location is printed at the end of the Console.</span>
                  </div>
                  <div className="field wide">
                    <span>Prefix and artwork</span>
                    <div className="btn-row">
                      <button onClick={() => run(() => api.openFolder(game.prefix))}>Open prefix (compatdata)</button>
                      <button onClick={runOther} disabled={running}>
                        Run another .exe in prefix…
                      </button>
                      {steamButtons}
                    </div>
                    <span className="note">
                      Prefix: <code>{game.prefix}</code>
                    </span>
                  </div>
                </div>
              )}

              <div className="actions wide">
                <button disabled={!dirty} onClick={save}>
                  Save changes
                </button>
                <button onClick={() => run(() => api.openFolder(game.installDir))}>Open game folder</button>
                {windows && (
                  <>
                    {steamButtons}
                    <button onClick={runOther} disabled={running}>
                      Run another .exe…
                    </button>
                  </>
                )}
                <span className="spacer" />
                {!windows && (
                  <button className={advanced ? "on" : ""} aria-expanded={advanced} aria-controls="game-advanced" onClick={() => setAdvanced((a) => !a)}>
                    Advanced
                  </button>
                )}
                <button onClick={() => setRemoving(true)}>Remove game…</button>
              </div>
            </div>
          )}
        </div>
      </section>

      <LibraryStrip games={games} current={game.id} onOpen={onOpen} onAll={onBack} />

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

/** The library along the bottom of a game page: three games at a time, the open one marked. */
function LibraryStrip({ games, current, onOpen, onAll }: { games: Game[]; current: string; onOpen: (id: string) => void; onAll: () => void }) {
  const shelf = useRef<HTMLDivElement>(null);
  const [ends, setEnds] = useState({ start: true, end: true });

  const measure = () => {
    const el = shelf.current;
    if (el) setEnds({ start: el.scrollLeft < 2, end: el.scrollLeft > el.scrollWidth - el.clientWidth - 2 });
  };
  useEffect(() => {
    const el = shelf.current;
    if (!el) return;
    // Start with the open game in view, without animating on arrival.
    // (Not scrollIntoView: that also scrolls every ancestor, the window included.)
    const open = el.querySelector<HTMLElement>('[aria-current="true"]');
    if (open) el.scrollLeft = open.offsetLeft - el.offsetLeft;
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [current, games.length]);

  const step = (dir: 1 | -1) => {
    const el = shelf.current;
    const first = el?.firstElementChild as HTMLElement | null;
    if (el && first) el.scrollBy({ left: dir * (first.getBoundingClientRect().width + 12), behavior: "smooth" });
  };

  if (games.length < 2) return null;
  return (
    <section className="strip" aria-label="Your library">
      <div className="strip-head">
        <h2>Library</h2>
        <button className="quiet" onClick={onAll}>
          All games <Icon name="next" />
        </button>
      </div>
      <div className="strip-row">
        <button className="arrow" aria-label="Earlier games" disabled={ends.start} onClick={() => step(-1)}>
          <Icon name="prev" />
        </button>
        <div className="shelf" ref={shelf} onScroll={measure}>
          {games.map((g) => {
            const art = artSrc(g.art?.header ?? g.art?.hero);
            return (
              <button key={g.id} className="cover" aria-current={g.id === current} onClick={() => g.id !== current && onOpen(g.id)}>
                {art ? <img src={art} alt="" loading="lazy" /> : <span className="cover-blank">{g.name.slice(0, 2).toUpperCase()}</span>}
                <span className="cover-name">{g.name}</span>
              </button>
            );
          })}
        </div>
        <button className="arrow" aria-label="More games" disabled={ends.end} onClick={() => step(1)}>
          <Icon name="next" />
        </button>
      </div>
    </section>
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
