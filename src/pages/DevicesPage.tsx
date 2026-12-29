import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, Game, SyncStatus, Settings, errorText, formatBytes, IS_WINDOWS } from "../api";
import "../styles/devices.css";

/** Pair with your other PCs, copy games from them, and see transfers. */
export default function DevicesPage({
  settings,
  games,
  onGoSettings,
  run,
}: {
  settings: Settings;
  games: Game[];
  onGoSettings: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The PIN being typed for each PC found on the network, and which one is being checked.
  const [pins, setPins] = useState<Record<string, string>>({});
  const [checking, setChecking] = useState<string | null>(null);

  useEffect(() => {
    api.syncStatus().then(setStatus).catch((e) => setError(errorText(e)));
    // PCs come and go, and this PC's PIN changes when it is used: keep the page current.
    const poll = setInterval(() => api.syncStatus().then(setStatus).catch(() => {}), 3000);
    const un = [
      listen<SyncStatus>("sync-status", (e) => setStatus(e.payload)),
      listen<string>("sync-error", (e) => setError(e.payload)),
    ];
    return () => {
      clearInterval(poll);
      un.forEach((p) => p.then((f) => f()));
    };
  }, [settings.syncEnabled]);

  const formatPin = (pin: string) => (pin.length === 6 ? `${pin.slice(0, 3)} ${pin.slice(3)}` : pin);
  const pair = async (d: { deviceId: string; name: string; address: string }) => {
    setChecking(d.deviceId);
    setError(null);
    try {
      await api.syncPair(d.deviceId, d.name, d.address, pins[d.deviceId] ?? "");
      setPins((prev) => ({ ...prev, [d.deviceId]: "" }));
      setStatus(await api.syncStatus());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setChecking(null);
    }
  };

  if (!settings.syncEnabled) {
    return (
      <div className="page">
        <header className="page-head">
          <h1>Devices</h1>
        </header>
        <div className="empty">
          <p>Sync is off.</p>
          <p className="muted">
            Turn it on in Settings to sync saves between your PCs and copy games from one PC to another over your home
            network. It uses a built-in copy of Syncthing that only talks to your local network.
          </p>
          <button className="main" onClick={onGoSettings}>
            Open sync settings
          </button>
        </div>
      </div>
    );
  }

  const haveSteam = new Set(games.map((g) => g.steamAppId).filter(Boolean));
  const haveName = new Set(games.map((g) => g.name.toLowerCase()));

  return (
    <div className="page">
      <header className="page-head">
        <h1>Devices</h1>
      </header>

      {error && (
        <div className="notice warn" onClick={() => setError(null)}>
          {error}
        </div>
      )}

      <div className="sec">
        <h2>This PC</h2>
        {status?.running ? (
          <div className="pc-duo">
            {status.pin && (
              <div className="pc-box">
                <span className="pc-lbl">This PC's PIN</span>
                <div className="pc-big" aria-label={`PIN ${status.pin.split("").join(" ")}`}>
                  {formatPin(status.pin)}
                </div>
                <span className="pc-lbl">Works once, then changes</span>
              </div>
            )}
            <div className="pc-box">
              <span className="pc-lbl">Name</span>
              <div className="pc-big pc-name" title={status.deviceName}>
                {status.deviceName}
              </div>
              <span className="pc-lbl">
                Port {status.port} (TCP and UDP) · ID {status.deviceId.slice(0, 7)}
              </span>
            </div>
          </div>
        ) : (
          <p className="help mid">Starting sync…</p>
        )}
        <p className="help mid">
          To pair two PCs, type each one's PIN into the other, in either order.{" "}
          {IS_WINDOWS ? (
            <>
              If a PC doesn't appear below, allow Open Launcher through Windows Firewall on both (port{" "}
              {settings.syncPort}, TCP and UDP).
            </>
          ) : (
            <>If a PC doesn't appear below, allow port {settings.syncPort} through the firewall on both.</>
          )}
        </p>
      </div>

      {status && status.discovered.length > 0 && (
        <div className="sec">
          <h2>Found on your network</h2>
          <div className="rows">
            {status.discovered.map((d) => {
              const wantsOurs = status.pinGiven.some((p) => p.deviceId === d.deviceId);
              const gaveOurs = status.pinWanted.some((p) => p.deviceId === d.deviceId);
              return (
                <div key={d.deviceId} className="lrow">
                  <div className="grow">
                    <div className="name">
                      <span>{d.name}</span>
                    </div>
                    <div className="meta">
                      {d.address.replace("tcp://", "")} · ID {d.deviceId.slice(0, 7)}
                    </div>
                    {wantsOurs && (
                      <div className="note ok">
                        Its PIN was accepted. Now type this PC's PIN, {formatPin(status.pin)}, into {d.name} to finish.
                      </div>
                    )}
                    {gaveOurs && !wantsOurs && (
                      <div className="note ok">
                        This PC's PIN was typed into {d.name}. Type {d.name}'s PIN here to finish.
                      </div>
                    )}
                  </div>
                  {!wantsOurs && (
                    <form
                      className="pair-form"
                      onSubmit={(e) => {
                        e.preventDefault();
                        pair(d);
                      }}
                    >
                      <input
                        className="fix"
                        inputMode="numeric"
                        autoComplete="off"
                        maxLength={7}
                        placeholder="Its PIN"
                        aria-label={`PIN shown on ${d.name}`}
                        value={pins[d.deviceId] ?? ""}
                        onChange={(e) => setPins((prev) => ({ ...prev, [d.deviceId]: e.target.value.replace(/[^0-9 ]/g, "") }))}
                      />
                      <button
                        className="sm fix main"
                        type="submit"
                        disabled={checking === d.deviceId || (pins[d.deviceId] ?? "").replace(/\D/g, "").length !== 6}
                      >
                        {checking === d.deviceId ? "Checking…" : "Pair"}
                      </button>
                    </form>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {status && status.paired.length > 0 && (
        <div className="sec">
          <h2>Paired</h2>
          <div className="rows">
            {status.paired.map((p) => (
              <div key={p.deviceId} className="lrow">
                <div className="grow">
                  <div className="name">
                    <span>{p.name}</span>
                  </div>
                  <div className="meta">
                    {p.address ? p.address.replace("tcp://", "") : "not connected"} · saves sync with this PC
                  </div>
                </div>
                <span className={`status fix${p.connected ? " ok" : ""}`}>{p.connected ? "Connected" : "Offline"}</span>
                <button className="sm fix" onClick={() => run(() => api.syncUnpair(p.deviceId))}>
                  Unpair
                </button>
              </div>
            ))}
          </div>
        </div>
      )}

      {status?.paired.map((p) => (
        <div key={p.deviceId} className="sec">
          <h2>Games on {p.name}</h2>
          {p.games.length === 0 ? (
            <p className="help">{p.catalogUpdated ? "No games in that library." : "Waiting for its library list…"}</p>
          ) : (
            <div className="rows">
              {p.games.map((g) => {
                const have = (g.steamAppId && haveSteam.has(g.steamAppId)) || haveName.has(g.name.toLowerCase());
                const copying = status.transfers.some((t) => t.game.id === g.id && t.peerId === p.deviceId && t.state !== "done" && t.state !== "error");
                return (
                  <div key={g.id} className="lrow">
                    <div className="grow">
                      <div className="name">
                        <span>{g.name}</span>
                      </div>
                      <div className="meta">
                        {formatBytes(g.size)}
                        {g.root === "prefix" && " · installed inside its prefix"}
                      </div>
                    </div>
                    {have ? <span className="status fix ok">In your library</span> : <span className="fix" />}
                    <button
                      className={have || copying ? "sm fix" : "sm fix main"}
                      disabled={!p.connected || copying}
                      onClick={() => run(() => api.syncRequestGame(p.deviceId, g.id))}
                    >
                      {copying ? "Copying…" : have ? "Copy again" : "Copy to this PC"}
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      ))}

      {status && status.transfers.length > 0 && (
        <div className="sec">
          <h2>Copies</h2>
          <div className="rows">
            {status.transfers.map((t) => {
              const pct = t.totalBytes ? Math.min(100, (t.doneBytes / t.totalBytes) * 100) : 0;
              return (
                <div key={t.folderId} className="lrow">
                  <div className="grow">
                    <div className="name">
                      <span>{t.game.name}</span>
                    </div>
                    <div className="meta">
                      From {t.peerName}
                      {t.state === "waiting" && " · Waiting for the other PC to start sending…"}
                      {t.state === "copying" && ` · ${formatBytes(t.doneBytes)} / ${formatBytes(t.totalBytes || t.game.size)}`}
                      {t.state === "done" && " · Copied and added to your library"}
                    </div>
                    {t.state === "error" && <div className="note warn">{t.error}</div>}
                    {(t.state === "copying" || t.state === "waiting") && (
                      <div className="bar">
                        <i style={{ width: `${pct}%` }} />
                      </div>
                    )}
                  </div>
                  <span className={`status fix${t.state === "done" ? " ok" : t.state === "error" ? " warn" : ""}`}>
                    {t.state === "waiting" && "Waiting"}
                    {t.state === "copying" && "Copying"}
                    {t.state === "done" && "Done"}
                    {t.state === "error" && "Error"}
                  </span>
                  <button className="sm fix" onClick={() => run(() => api.syncCancelTransfer(t.folderId))}>
                    {t.state === "done" ? "Clear" : "Cancel"}
                  </button>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {status?.running && status.paired.length === 0 && status.discovered.length === 0 && status.pending.length === 0 && (
        <div className="empty muted">
          No other PCs found yet. Install Open Launcher on your other PC, turn sync on with the same port ({settings.syncPort}),
          and it'll appear here within a few seconds.
        </div>
      )}
    </div>
  );
}
