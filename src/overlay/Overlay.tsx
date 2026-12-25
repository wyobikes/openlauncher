import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/*
 * The in-game overlay page. It is shown inside a transparent window laid exactly over the game:
 * the statistics block sits in a corner, and the menu covers the game when the Guide button is
 * pressed. The launcher's Rust side owns the controller, so navigation arrives as events;
 * the keyboard works too, for testing at a desk.
 */

type Corner = "top-left" | "top-right" | "bottom-left" | "bottom-right";
type Level = "fps" | "standard" | "full";

interface OverlaySettings {
  guideMenu: boolean;
  showStats: boolean;
  position: Corner;
  level: Level;
  pauseGame: boolean;
}

interface OverlayState {
  gameId: string;
  gameName: string;
  settings: OverlaySettings;
  menuOpen: boolean;
  os: string;
}

interface Stats {
  fps: number | null;
  frameMs: number | null;
  cpu: number | null;
  cpuTemp: number | null;
  gpu: number | null;
  gpuTemp: number | null;
  vramUsed: number | null;
  vramTotal: number | null;
  ramUsed: number | null;
  ramTotal: number | null;
  fpsNote: string | null;
  notes: string[];
}

type Input = "up" | "down" | "left" | "right" | "accept" | "back";

const CORNERS: { id: Corner; label: string }[] = [
  { id: "top-left", label: "Upper left" },
  { id: "top-right", label: "Upper right" },
  { id: "bottom-left", label: "Lower left" },
  { id: "bottom-right", label: "Lower right" },
];
const LEVELS: { id: Level; label: string; detail: string }[] = [
  { id: "fps", label: "FPS", detail: "Frames per second only" },
  { id: "standard", label: "FPS, CPU, GPU, RAM", detail: "Load of the processor and graphics card, memory in use" },
  { id: "full", label: "Everything", detail: "Adds CPU and GPU temperatures and video memory" },
];

const gb = (bytes: number) => `${(bytes / 1024 ** 3).toFixed(1)} GB`;
const pct = (v: number | null) => (v == null ? "—" : `${Math.round(v)}%`);
const temp = (v: number | null) => (v == null ? "—" : `${Math.round(v)}°C`);
const heat = (v: number | null) => (v == null ? "" : v >= 90 ? "hot" : v >= 80 ? "warm" : "");

function Hud({ stats, settings }: { stats: Stats; settings: OverlaySettings }) {
  const level = settings.level;
  const ramPct = stats.ramUsed != null && stats.ramTotal ? (stats.ramUsed / stats.ramTotal) * 100 : null;
  return (
    <div className={`hud ${settings.position}`}>
      <div className="fps">
        <b>{stats.fps == null ? "—" : Math.round(stats.fps)}</b>
        <span>FPS{stats.frameMs != null ? ` · ${stats.frameMs.toFixed(1)} ms` : ""}</span>
      </div>
      {level !== "fps" && (
        <>
          <div className="row">
            <span>CPU</span>
            <span>
              {pct(stats.cpu)}
              {level === "full" && <> · <span className={heat(stats.cpuTemp)}>{temp(stats.cpuTemp)}</span></>}
            </span>
          </div>
          <div className="row">
            <span>GPU</span>
            <span>
              {pct(stats.gpu)}
              {level === "full" && <> · <span className={heat(stats.gpuTemp)}>{temp(stats.gpuTemp)}</span></>}
            </span>
          </div>
          {level === "full" && (
            <div className="row">
              <span>VRAM</span>
              <span>{stats.vramUsed == null ? "—" : gb(stats.vramUsed)}{stats.vramTotal ? ` / ${gb(stats.vramTotal)}` : ""}</span>
            </div>
          )}
          <div className="row">
            <span>RAM</span>
            <span>{level === "full" && stats.ramUsed != null ? gb(stats.ramUsed) : pct(ramPct)}</span>
          </div>
        </>
      )}
    </div>
  );
}

type Screen = "main" | "stats" | "position" | "level";

interface Item {
  label: string;
  value?: string;
  valueOn?: boolean;
  arrow?: boolean;
  onAccept: () => void;
}

export default function Overlay() {
  const [state, setState] = useState<OverlayState | null>(null);
  const [stats, setStats] = useState<Stats | null>(null);
  const [screen, setScreen] = useState<Screen>("main");
  const [focus, setFocus] = useState(0);
  const itemsRef = useRef<Item[]>([]);

  useEffect(() => {
    invoke<OverlayState | null>("overlay_state").then(setState);
    const unlisten = [
      listen<OverlayState>("overlay-state", (e) => setState(e.payload)),
      listen<Stats>("overlay-stats", (e) => {
        setStats(e.payload);
        // Inside gamescope the window is composited from whatever the engine last committed, so
        // every update repaints the whole page rather than only the digits that changed.
        document.documentElement.classList.toggle("tick");
      }),
      listen<boolean>("overlay-menu", (e) => {
        setState((s) => (s ? { ...s, menuOpen: e.payload } : s));
        if (e.payload) {
          setScreen("main");
          setFocus(0);
        }
      }),
      listen<Input>("overlay-input", (e) => handle(e.payload)),
    ];
    return () => {
      unlisten.forEach((p) => p.then((f) => f()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const save = useCallback(
    (patch: Partial<OverlaySettings>) => {
      setState((s) => {
        if (!s) return s;
        const settings = { ...s.settings, ...patch };
        invoke("overlay_set", { settings }).catch(() => {});
        return { ...s, settings };
      });
    },
    [],
  );

  const close = useCallback(() => {
    invoke("overlay_menu", { open: false }).catch(() => {});
  }, []);

  const go = useCallback((next: Screen) => {
    setScreen(next);
    setFocus(0);
  }, []);

  const handle = useCallback(
    (input: Input) => {
      const items = itemsRef.current;
      switch (input) {
        case "up":
          setFocus((f) => (items.length ? (f - 1 + items.length) % items.length : 0));
          break;
        case "down":
          setFocus((f) => (items.length ? (f + 1) % items.length : 0));
          break;
        case "accept":
          items[focusRef.current]?.onAccept();
          break;
        case "back":
          if (screenRef.current === "main") close();
          else if (screenRef.current === "stats") go("main");
          else go("stats");
          break;
        default:
          break;
      }
    },
    [close, go],
  );

  // The handlers above read the latest values through refs, so the event listener never goes stale.
  const focusRef = useRef(0);
  const screenRef = useRef<Screen>("main");
  focusRef.current = focus;
  screenRef.current = screen;

  useEffect(() => {
    const keys: Record<string, Input> = {
      ArrowUp: "up",
      ArrowDown: "down",
      ArrowLeft: "left",
      ArrowRight: "right",
      Enter: "accept",
      " ": "accept",
      Escape: "back",
      Backspace: "back",
    };
    const onKey = (e: KeyboardEvent) => {
      const input = keys[e.key];
      if (input) {
        e.preventDefault();
        handle(input);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [handle]);

  if (!state) return null;
  const { settings, menuOpen } = state;

  let items: Item[] = [];
  let title: string | null = null;
  if (screen === "main") {
    items = [
      { label: "Return to game", onAccept: close },
      { label: "Return to desktop", onAccept: () => invoke("overlay_action", { action: "desktop" }).catch(() => {}) },
      { label: "Display statistics", value: settings.showStats ? "On" : "Off", valueOn: settings.showStats, arrow: true, onAccept: () => go("stats") },
    ];
  } else if (screen === "stats") {
    title = "Display statistics";
    items = [
      { label: "Show statistics", value: settings.showStats ? "On" : "Off", valueOn: settings.showStats, onAccept: () => save({ showStats: !settings.showStats }) },
      { label: "Position", value: CORNERS.find((c) => c.id === settings.position)?.label, arrow: true, onAccept: () => go("position") },
      { label: "Level of detail", value: LEVELS.find((l) => l.id === settings.level)?.label, arrow: true, onAccept: () => go("level") },
      { label: "Back", onAccept: () => go("main") },
    ];
  } else if (screen === "position") {
    title = "Position";
    items = CORNERS.map((c) => ({
      label: c.label,
      value: c.id === settings.position ? "✓" : undefined,
      valueOn: c.id === settings.position,
      onAccept: () => {
        save({ position: c.id, showStats: true });
        go("stats");
      },
    }));
  } else {
    title = "Level of detail";
    items = LEVELS.map((l) => ({
      label: l.label,
      value: l.id === settings.level ? "✓" : l.detail,
      valueOn: l.id === settings.level,
      onAccept: () => {
        save({ level: l.id, showStats: true });
        go("stats");
      },
    }));
  }
  itemsRef.current = items;

  return (
    <>
      {settings.showStats && stats && !menuOpen && <Hud stats={stats} settings={settings} />}
      {menuOpen && (
        <div className="menu-backdrop" onClick={close}>
          <div className="menu" onClick={(e) => e.stopPropagation()}>
            <div className="menu-head">
              <span className="brand">Open Launcher</span>
              <span className="game">{state.gameName}</span>
              {settings.pauseGame && <span className="paused">Paused</span>}
            </div>
            <div className="menu-body">
              {title && <div className="menu-title">{title}</div>}
              {items.map((item, i) => (
                <button
                  key={item.label}
                  className={`item ${i === focus ? "focused" : ""}`}
                  onMouseEnter={() => setFocus(i)}
                  onClick={item.onAccept}
                >
                  <span className="label">{item.label}</span>
                  {item.value && <span className={`value ${item.valueOn ? "on" : ""}`}>{item.value}</span>}
                  {item.arrow && <span className="arrow">›</span>}
                </button>
              ))}
              {screen === "stats" && stats?.fpsNote && <div className="note">{stats.fpsNote}</div>}
              {screen === "stats" && stats && stats.notes.length > 0 && (
                <div className="sources">
                  {stats.notes.map((n) => (
                    <div key={n}>{n}</div>
                  ))}
                </div>
              )}
            </div>
            <div className="menu-foot">
              <span><b>A</b> Select</span>
              <span><b>B</b> Back</span>
              <span><b>⊕</b> Close</span>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
