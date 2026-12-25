import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, Game, SyncStatus, Settings, errorText, formatBytes, IS_WINDOWS } from "../api";
import Icon from "../components/Icon";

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
        <h2>This PC</h2>
        {status?.running ? (
          <div className="small muted">
            <b className="ok-text">{status.deviceName}</b> · listening on port {status.port} (TCP and UDP) on your local
            network · ID {status.deviceId.slice(0, 7)}
          </div>
        ) : (
          <div className="small muted">Starting sync…</div>
        )}
        {status?.running && status.pin && (
          <div className="pin-box">
            <span className="small muted">This PC's PIN</span>
            <b className="pin" aria-label={`PIN ${status.pin.split("").join(" ")}`}>{formatPin(status.pin)}</b>
            <span className="small muted">
              To pair two PCs, type each one's PIN into the other, in either order. A PIN works once and then changes.
            </span>
          </div>
        )}
        <div className="small muted">
          Other PCs running Open Launcher with sync on and the same port show up below. If nothing appears, allow port{" "}
          {settings.syncPort} (TCP and UDP) through the firewall on both PCs.{" "}
          {IS_WINDOWS ? (
            <>On Windows, allow Open Launcher and Syncthing on private networks when Windows Firewall asks.</>
          ) : (
            <>For example: <code>sudo ufw allow from 192.168.0.0/16 to any port {settings.syncPort}</code>.</>
          )}
        </div>
      </section>

      {status && status.discovered.length > 0 && (
        <section className="card">
          <h2>Found on your network</h2>
          {status.discovered.map((d) => {
            const wantsOurs = status.pinGiven.some((p) => p.deviceId === d.deviceId);
            const gaveOurs = status.pinWanted.some((p) => p.deviceId === d.deviceId);
            return (
              <div key={d.deviceId} className="list-row">
                <div>
                  <b>{d.name}</b>
                  <div className="small muted">
                    {d.address.replace("tcp://", "")} · ID {d.deviceId.slice(0, 7)}
                  </div>
                  {wantsOurs && (
                    <div className="small ok-text">
                      Its PIN was accepted. Now type this PC's PIN, {formatPin(status.pin)}, into {d.name} to finish.
                    </div>
                  )}
                  {gaveOurs && !wantsOurs && (
                    <div className="small ok-text">
                      This PC's PIN was typed into {d.name}. Type {d.name}'s PIN here to finish.
                    </div>
                  )}
                </div>
                {!wantsOurs && (
                  <form
                    className="row pin-entry"
                    onSubmit={(e) => {
                      e.preventDefault();
                      pair(d);
                    }}
                  >
                    <input
                      className="pin-input"
                      inputMode="numeric"
                      autoComplete="off"
                      maxLength={7}
                      placeholder="Its PIN"
                      aria-label={`PIN shown on ${d.name}`}
                      value={pins[d.deviceId] ?? ""}
                      onChange={(e) => setPins((prev) => ({ ...prev, [d.deviceId]: e.target.value.replace(/[^0-9 ]/g, "") }))}
                    />
                    <button
                      className="primary"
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
        </section>
      )}

      {status && status.transfers.length > 0 && (
        <section className="card">
          <h2>Copies</h2>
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
                <button className="icon-btn" title={t.state === "done" ? "Clear" : "Cancel"} aria-label={t.state === "done" ? "Clear" : "Cancel"} onClick={() => run(() => api.syncCancelTransfer(t.folderId))}>
                  <Icon name="close" />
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
            {p.address ? p.address.replace("tcp://", "") : "not connected"} · saves sync with this PC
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
