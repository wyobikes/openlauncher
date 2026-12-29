import { useEffect, useState } from "react";
import { api, Download, ExeCandidate, PROVIDER_LABEL, formatBytes, IS_WINDOWS } from "../api";
import ExePicker from "../components/ExePicker";
import Modal from "../components/Modal";
import Icon from "../components/Icon";
import "../styles/downloads.css";

const STATUS_LABEL: Record<Download["status"], string> = {
  remote: "On debrid server",
  waiting: "Queued",
  active: "Downloading",
  paused: "Paused",
  error: "Error",
  processing: "Extracting…",
  multipart: "Part of a multi-part archive",
  ready: "Ready to add",
  done: "Done",
  failed: "Failed",
};

export default function DownloadsPage({
  downloads,
  onImported,
  run,
}: {
  downloads: Download[];
  onImported: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const [url, setUrl] = useState("");
  const [importing, setImporting] = useState<Download | null>(null);
  const [cancelling, setCancelling] = useState<Download | null>(null);

  const add = () =>
    run(async () => {
      await api.addDownload(url);
      setUrl("");
    });

  return (
    <div className="page">
      <header className="page-head">
        <h1>Downloads</h1>
        <button onClick={() => run(() => api.clearFinishedDownloads())}>Clear finished</button>
      </header>

      <div className="sec">
        <div className="inline dl-add">
          <input
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && url && add()}
            placeholder="Paste a direct link, hoster link or magnet link"
          />
          <button className="main" disabled={!url} onClick={add}>
            Download
          </button>
        </div>
      </div>

      {downloads.length === 0 && (
        <div className="empty muted">
          Nothing here yet. Click a download link in the Browser, or paste a link above. Archives are extracted
          into your library automatically.
        </div>
      )}

      {downloads.length > 0 && (
        <div className="sec">
          <div className="rows">
            {downloads.map((d) => {
              const pct = d.total > 0 ? Math.min(100, (d.completed / d.total) * 100) : 0;
              return (
                <div key={d.id} className={`lrow dl-row status-${d.status}`}>
                  <div className="grow">
                    <div className="name" title={d.url}>
                      {d.kind.type === "proton" && <span className="tag">Proton</span>}
                      {(d.source === "magnet" || d.debrid?.kind === "torrent") && <span className="tag">Torrent</span>}
                      {d.debrid && <span className="tag ok">{PROVIDER_LABEL[d.debrid.provider]}</span>}
                      <span>{d.name}</span>
                    </div>
                    <div className="meta">
                      {STATUS_LABEL[d.status]}
                      {d.status === "remote" && d.debrid && ` · ${d.debrid.remoteStatus || "queued"} · ${Math.round(d.debrid.remoteProgress * 100)}%`}
                      {d.parts.length > 1 && ` · ${d.parts.filter((p) => p.done).length}/${d.parts.length} files`}
                      {d.status === "active" && d.speed > 0 && ` · ${formatBytes(d.speed)}/s`}
                      {d.total > 0 && ` · ${formatBytes(d.completed)} / ${formatBytes(d.total)}`}
                      {d.browserManaged && d.status === "active" && " · downloading in browser"}
                    </div>
                    {d.status === "remote" && d.debrid && (
                      <div className="bar">
                        <i style={{ width: `${Math.round(d.debrid.remoteProgress * 100)}%` }} />
                      </div>
                    )}
                    {["active", "waiting", "paused"].includes(d.status) && (
                      <div className="bar">
                        <i style={{ width: `${pct}%` }} />
                      </div>
                    )}
                    {d.status === "processing" && (
                      <div className="bar indeterminate">
                        <i />
                      </div>
                    )}
                    {d.error && <div className="note warn">{d.error}</div>}
                    {d.result && <div className="meta">→ {d.result}</div>}
                    {d.status === "multipart" && (
                      <div className="note">Download every part, then press Extract on any of them.</div>
                    )}
                  </div>
                  {d.status === "active" && !d.browserManaged && (
                    <button className="sm" onClick={() => run(() => api.pauseDownload(d.id))}>Pause</button>
                  )}
                  {(d.status === "paused" || (d.status === "error" && !d.browserManaged)) && (
                    <button className="sm" onClick={() => run(() => api.resumeDownload(d.id))}>
                      {d.status === "paused" ? "Resume" : "Retry"}
                    </button>
                  )}
                  {d.source === "browser" && !d.browserManaged && (d.status === "error" || d.status === "failed") && (
                    <button className="sm" title="The site refused the fast downloader: let the browser download it" onClick={() => run(() => api.chromiumDownloadInBrowser(d.id))}>
                      Download in browser
                    </button>
                  )}
                  {(d.status === "multipart" || (d.status === "failed" && d.files.length > 0)) && (
                    <button className="sm" onClick={() => run(() => api.extractDownload(d.id))}>Extract</button>
                  )}
                  {d.status === "ready" && (
                    <button className="sm main" onClick={() => setImporting(d)}>
                      Add to library
                    </button>
                  )}
                  {d.result && <button className="sm" onClick={() => run(() => api.openFolder(d.result!))}>Open</button>}
                  {d.status !== "processing" && (
                    <button className="sm icon-btn" title="Remove" aria-label="Remove" onClick={() => setCancelling(d)}>
                      <Icon name="close" />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {importing && (
        <ImportDialog
          download={importing}
          onClose={() => setImporting(null)}
          onDone={() => {
            setImporting(null);
            onImported();
          }}
          run={run}
        />
      )}

      {cancelling && (
        <Modal
          title="Remove download"
          onClose={() => setCancelling(null)}
          footer={
            <>
              <button onClick={() => setCancelling(null)}>Keep</button>
              {["remote", "waiting", "active", "paused", "error", "multipart", "failed"].includes(cancelling.status) && (
                <button
                  onClick={() =>
                    run(async () => {
                      await api.cancelDownload(cancelling.id, true);
                      setCancelling(null);
                    })
                  }
                >
                  Remove and delete file
                </button>
              )}
              <button
                onClick={() =>
                  run(async () => {
                    await api.cancelDownload(cancelling.id, false);
                    setCancelling(null);
                  })
                }
              >
                Remove from list
              </button>
            </>
          }
        >
          <p>{cancelling.name}</p>
          {cancelling.result && (
            <p className="small muted">The extracted folder in your library isn't touched: {cancelling.result}</p>
          )}
        </Modal>
      )}
    </div>
  );
}

function ImportDialog({
  download,
  onClose,
  onDone,
  run,
}: {
  download: Download;
  onClose: () => void;
  onDone: () => void;
  run: (fn: () => Promise<unknown>) => Promise<void>;
}) {
  const folder = download.result!;
  const [candidates, setCandidates] = useState<ExeCandidate[]>([]);
  const [exe, setExe] = useState("");
  const [name, setName] = useState(folder.split("/").pop() ?? "");
  const [scanning, setScanning] = useState(true);

  useEffect(() => {
    api.scanExecutables(folder).then((c) => {
      setCandidates(c);
      setExe(c[0]?.path ?? "");
      setScanning(false);
    });
  }, [folder]);

  const selected = candidates.find((c) => c.path === exe);

  const importIt = (runInstaller: boolean) =>
    run(async () => {
      const game = await api.importDownload(download.id, name, exe);
      if (runInstaller) await api.launchGame(game.id);
      onDone();
    });

  return (
    <Modal
      title="Add to library"
      onClose={onClose}
      footer={
        <>
          <button onClick={onClose}>Cancel</button>
          {selected?.installer ? (
            <button className="main" disabled={!exe || !name} onClick={() => importIt(true)}>
              Add and run installer
            </button>
          ) : (
            <button className="main" disabled={!exe || !name} onClick={() => importIt(false)}>
              Add game
            </button>
          )}
        </>
      }
    >
      <label className="field">
        <span>Name</span>
        <input value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <label className="field">
        <span>Game executable</span>
        {scanning ? <div className="muted">Scanning for .exe files…</div> : <ExePicker value={exe} onChange={setExe} candidates={candidates} baseDir={folder} />}
      </label>
      {selected?.installer && (
        <p className="notice">
          {IS_WINDOWS ? (
            <>
              This looks like an installer. Press Play to run it and install the game. When it finishes, open the game,
              go to <b>Properties</b>, and pick the installed .exe with Browse.
            </>
          ) : (
            <>
              This looks like an installer. It runs inside the game's own prefix. When it finishes, open the game, go
              to <b>Properties</b>, and pick the installed .exe from the list. It will be under <code>pfx/drive_c</code>.
            </>
          )}
        </p>
      )}
      <p className="small muted">Folder: {folder}</p>
    </Modal>
  );
}
