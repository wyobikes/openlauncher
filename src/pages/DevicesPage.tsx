import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, Game, SyncStatus, Settings, errorText, formatBytes } from "../api";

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
  const [lastCode, setLastCode] = useState<{ name: string; code: string } | null>(null);

  useEffect(() => {
    api.syncStatus().then(setStatus).catch((e) => setError(errorText(e)));
    const un = [
      listen<SyncStatus>("sync-status", (e) => setStatus(e.payload)),
      listen<string>("sync-error", (e) => setError(e.payload)),
    ];
    return () => {
      un.forEach((p) => p.then((f) => f()));
    };
  }, [settings.syncEnabled]);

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
          <button className="primary" onClick={onGoSettings}>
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

      <section className="card">
        <h3>This PC</h3>
        {status?.running ? (
          <div className="small muted">
            <b className="ok-text">{status.deviceName}</b> · listening on port {status.port} (TCP and UDP) on your local
            network · ID {status.deviceId.slice(0, 7)}
          </div>
        ) : (
          <div className="small muted">Starting sync…</div>
        )}
        <div className="small muted">
          Other PCs running Open Launcher with sync on and the same port show up below. If nothing appears, allow port{" "}
          {settings.syncPort} through the firewall on both PCs, e.g. <code>sudo ufw allow from 192.168.0.0/16 to any port {settings.syncPort}</code>.
        </div>
      </section>

      {status && status.pending.length > 0 && (
        <section className="card">
          <h3>Pairing requests</h3>
          {status.pending.map((p) => (
            <div key={p.deviceId} className="list-row">
              <div>
                <b>{p.name}</b> wants to pair · code <b className="pair-code">{p.pairCode}</b>
                <div className="small muted">
                  Only accept if the other PC shows the same code. {p.address}
                </div>
              </div>
              <button className="primary" onClick={() => run(() => api.syncPair(p.deviceId, p.name))}>
                Accept
              </button>
              <button onClick={() => run(() => api.syncDismiss(p.deviceId))}>Decline</button>
            </div>
          ))}
        </section>
      )}

      {status && status.discovered.length > 0 && (
        <section className="card">
          <h3>Found on your network</h3>
          {status.discovered.map((d) => (
            <div key={d.deviceId} className="list-row">
              <div>
                <b>{d.name}</b>
                <div className="small muted">
                  {d.address.replace("tcp://", "")} · ID {d.deviceId.slice(0, 7)}
                </div>
              </div>
              <button
                className="primary"
                onClick={() =>
                  run(async () => {
                    const code = await api.syncPair(d.deviceId, d.name, d.address);
                    setLastCode({ name: d.name, code });
                  })
                }
              >
                Pair
              </button>
            </div>
          ))}
          {lastCode && (
            <div className="notice">
              Pairing request sent. On <b>{lastCode.name}</b>, open Devices and accept the request with code{" "}
              <b className="pair-code">{lastCode.code}</b>.
            </div>
          )}
        </section>
      )}

      {status && status.transfers.length > 0 && (
        <section className="card">
          <h3>Copies</h3>
          {status.transfers.map((t) => {
            const pct = t.totalBytes ? Math.min(100, (t.doneBytes / t.totalBytes) * 100) : 0;
            return (
              <div key={t.folderId} className="dl-item">
                <div className="dl-main">
                  <div className="dl-name">
                    {t.game.name} <span className="small muted">from {t.peerName}</span>
                  </div>
                  <div className="small muted">
                    {t.state === "waiting" && "Waiting for the other PC to start sending…"}
                    {t.state === "copying" && `${formatBytes(t.doneBytes)} / ${formatBytes(t.totalBytes || t.game.size)}`}
                    {t.state === "done" && "Copied and added to your library"}
                    {t.state === "error" && <span className="warn">{t.error}</span>}
                  </div>
                  {(t.state === "copying" || t.state === "waiting") && (
                    <div className="progress">
                      <div style={{ width: `${pct}%` }} />
                    </div>
                  )}
                </div>
                <button className="icon-btn" title={t.state === "done" ? "Clear" : "Cancel"} onClick={() => run(() => api.syncCancelTransfer(t.folderId))}>
                  ✕
                </button>
              </div>
            );
          })}
        </section>
      )}

      {status?.paired.map((p) => (
        <section key={p.deviceId} className="card">
          <div className="provider-head">
            <b>{p.name}</b>
            <span className={`tag ${p.connected ? "ok" : ""}`}>{p.connected ? "Connected" : "Offline"}</span>
            <button className="danger" onClick={() => run(() => api.syncUnpair(p.deviceId))}>
              Unpair
            </button>
          </div>
          <div className="small muted">
            Code {p.pairCode} · {p.address ? p.address.replace("tcp://", "") : "not connected"} · saves sync with this PC
          </div>
          {p.games.length === 0 ? (
            <div className="small muted">{p.catalogUpdated ? "No games in that library." : "Waiting for its library list…"}</div>
          ) : (
            <div className="list">
              {p.games.map((g) => {
                const have = (g.steamAppId && haveSteam.has(g.steamAppId)) || haveName.has(g.name.toLowerCase());
                const copying = status.transfers.some((t) => t.game.id === g.id && t.peerId === p.deviceId && t.state !== "done" && t.state !== "error");
                return (
                  <div key={g.id} className="list-row">
                    <div>
                      {g.name}
                      <div className="small muted">
                        {formatBytes(g.size)}
                        {g.root === "prefix" && " · installed inside its prefix"}
                      </div>
                    </div>
                    {have && <span className="tag ok">In your library</span>}
                    <button
                      className={have ? "" : "primary"}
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
        </section>
      ))}

      {status?.running && status.paired.length === 0 && status.discovered.length === 0 && status.pending.length === 0 && (
        <div className="empty muted">
          No other PCs found yet. Install Open Launcher on your other PC, turn sync on with the same port ({settings.syncPort}),
          and it'll appear here within a few seconds.
        </div>
      )}
    </div>
  );
}
