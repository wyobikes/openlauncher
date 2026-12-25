import { useEffect, useRef, useState } from "react";
import { api, Game, SteamResult, errorText } from "../api";
import Modal from "./Modal";
import Icon from "./Icon";

const DISMISS_KEY = "identify-dismissed";

function dismissed(id: string): boolean {
  try {
    return (JSON.parse(localStorage.getItem(DISMISS_KEY) ?? "[]") as string[]).includes(id);
  } catch {
    return false;
  }
}

function dismiss(id: string) {
  try {
    const list = JSON.parse(localStorage.getItem(DISMISS_KEY) ?? "[]") as string[];
    localStorage.setItem(DISMISS_KEY, JSON.stringify([...new Set([...list, id])]));
  } catch {
    /* storage unavailable: the prompt just shows again next time */
  }
}

/**
 * "Is this Hades?" banner for games that haven't been matched to Steam yet.
 * Yes → apply. No → open the search dialog.
 */
export function IdentifyPrompt({ game, onApplied }: { game: Game; onApplied: () => void }) {
  const [guess, setGuess] = useState<SteamResult | null>(null);
  const [query, setQuery] = useState("");
  const [state, setState] = useState<"loading" | "ask" | "none" | "applying" | "hidden">("loading");
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (game.steamAppId || dismissed(game.id)) {
      setState("hidden");
      return;
    }
    setState("loading");
    api
      .steamGuess(game.id)
      .then((g) => {
        setQuery(g.query);
        setGuess(g.best);
        setState(g.best ? "ask" : "none");
      })
      .catch(() => setState("none"));
  }, [game.id, game.steamAppId]);

  if (state === "hidden" || state === "loading") return null;

  const apply = async (r: SteamResult) => {
    setState("applying");
    setError(null);
    try {
      await api.steamApply(game.id, r.appId, r.name);
      setSearching(false);
      setState("hidden");
      onApplied();
    } catch (e) {
      setError(errorText(e));
      setState("ask");
    }
  };

  return (
    <>
      <div className="identify">
        {state === "ask" && guess ? (
          <>
            {guess.image && <img src={guess.image} alt="" />}
            <div className="identify-text">
              Is this game <b>{guess.name}</b>?
              <div className="small muted">Matched from "{query}" on Steam · app {guess.appId}</div>
            </div>
            <button className="primary" onClick={() => apply(guess)}>
              Yes
            </button>
            <button onClick={() => setSearching(true)}>No, search</button>
          </>
        ) : state === "applying" ? (
          <div className="identify-text muted">Fetching name and artwork from Steam…</div>
        ) : (
          <>
            <div className="identify-text">
              Couldn't match <b>{query || game.name}</b> to a Steam game.
            </div>
            <button className="primary" onClick={() => setSearching(true)}>
              Search Steam
            </button>
          </>
        )}
        <button
          className="icon-btn"
          title="Don't ask again for this game"
          onClick={() => {
            dismiss(game.id);
            setState("hidden");
          }}
        >
          <Icon name="close" />
        </button>
      </div>
      {error && <div className="small warn">{error}</div>}
      {searching && <SteamSearchDialog initial={query || game.name} onPick={apply} onClose={() => setSearching(false)} />}
    </>
  );
}

/** Search Steam as you type and pick a game. */
export function SteamSearchDialog({
  initial,
  onPick,
  onClose,
}: {
  initial: string;
  onPick: (r: SteamResult) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState(initial);
  const [results, setResults] = useState<SteamResult[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);

  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setResults([]);
      return;
    }
    const n = ++seq.current;
    setLoading(true);
    const t = window.setTimeout(() => {
      api
        .steamSearch(q)
        .then((r) => {
          if (n === seq.current) {
            setResults(r);
            setError(null);
          }
        })
        .catch((e) => n === seq.current && setError(errorText(e)))
        .finally(() => n === seq.current && setLoading(false));
    }, 300);
    return () => window.clearTimeout(t);
  }, [query]);

  return (
    <Modal title="Search game" onClose={onClose}>
      <input autoFocus value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Game name" />
      {loading && <div className="small muted">Searching Steam…</div>}
      {error && <div className="small warn">{error}</div>}
      <div className="steam-results">
        {results.map((r) => (
          <button key={r.appId} className="steam-result" onClick={() => onPick(r)}>
            {r.image ? <img src={r.image} alt="" /> : <span className="steam-noimg" />}
            <span className="steam-name">{r.name}</span>
            <span className="small muted">{r.appId}</span>
          </button>
        ))}
        {!loading && query.trim() && results.length === 0 && !error && (
          <div className="muted small">No Steam games found. Try a shorter or different name.</div>
        )}
      </div>
    </Modal>
  );
}
