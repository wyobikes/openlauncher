import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, DebridAccount, DebridStatus, Provider, PROVIDER_LABEL, errorText } from "../api";

const TOKEN_PAGE: Record<Provider, string> = {
  realdebrid: "https://real-debrid.com/apitoken",
  torbox: "https://torbox.app/settings",
};

/** Link / unlink debrid accounts and pick which one is used. Tokens never come back to the UI. */
export default function DebridSettings({ onChanged }: { onChanged: () => void }) {
  const [status, setStatus] = useState<DebridStatus | null>(null);
  const [accounts, setAccounts] = useState<Partial<Record<Provider, DebridAccount | string>>>({});
  const [tokens, setTokens] = useState<Record<Provider, string>>({ realdebrid: "", torbox: "" });
  const [busy, setBusy] = useState<Provider | null>(null);

  const refresh = async () => {
    const st = await api.debridStatus();
    setStatus(st);
    for (const p of ["realdebrid", "torbox"] as Provider[]) {
      const linked = p === "realdebrid" ? st.realdebridLinked : st.torboxLinked;
      if (linked) {
        api
          .debridAccount(p)
          .then((a) => setAccounts((prev) => ({ ...prev, [p]: a })))
          .catch((e) => setAccounts((prev) => ({ ...prev, [p]: errorText(e) })));
      }
    }
  };

  useEffect(() => {
    refresh();
  }, []);

  const link = async (p: Provider) => {
    setBusy(p);
    try {
      const account = await api.debridLink(p, tokens[p]);
      setAccounts((prev) => ({ ...prev, [p]: account }));
      setTokens((t) => ({ ...t, [p]: "" }));
      await refresh();
      onChanged();
    } catch (e) {
      setAccounts((prev) => ({ ...prev, [p]: errorText(e) }));
    } finally {
      setBusy(null);
    }
  };

  const unlink = async (p: Provider) => {
    await api.debridUnlink(p);
    setAccounts((prev) => ({ ...prev, [p]: undefined }));
    await refresh();
    onChanged();
  };

  const activate = async (p: Provider | null) => {
    await api.debridSetActive(p);
    await refresh();
    onChanged();
  };

  if (!status) return null;

  return (
    <div className="form">
      <div className="provider-list">
      {(["realdebrid", "torbox"] as Provider[]).map((p) => {
        const linked = p === "realdebrid" ? status.realdebridLinked : status.torboxLinked;
        const account = accounts[p];
        return (
          <div key={p} className="provider-card">
            <div className="provider-head">
              <b>{PROVIDER_LABEL[p]}</b>
              <span className="spacer" />
              {linked && status.active === p && <span className="tag ok">In use</span>}
              {linked && status.active !== p && <button onClick={() => activate(p)}>Use this</button>}
              {linked && <button className="danger" onClick={() => unlink(p)}>Unlink</button>}
            </div>
            {linked ? (
              typeof account === "string" ? (
                <div className="small warn">{account}</div>
              ) : account ? (
                <div className="small muted">
                  {account.user} · {account.premium ? "premium" : <span className="warn">not premium</span>}
                  {account.expires && ` · until ${new Date(account.expires).toLocaleDateString()}`}
                </div>
              ) : (
                <div className="small muted">Checking account…</div>
              )
            ) : (
              <>
                <div className="row">
                  <input
                    type="password"
                    autoComplete="off"
                    placeholder={`${PROVIDER_LABEL[p]} API token`}
                    value={tokens[p]}
                    onChange={(e) => setTokens((t) => ({ ...t, [p]: e.target.value }))}
                    onKeyDown={(e) => e.key === "Enter" && tokens[p] && link(p)}
                  />
                  <button className="primary" disabled={!tokens[p] || busy === p} onClick={() => link(p)}>
                    {busy === p ? "Checking…" : "Link"}
                  </button>
                </div>
                <div className="small muted">
                  Get your token at{" "}
                  <a href="#" onClick={(e) => { e.preventDefault(); openUrl(TOKEN_PAGE[p]); }}>
                    {TOKEN_PAGE[p].replace("https://", "")}
                  </a>
                  {p === "torbox" && " (API key section)"}. It's stored only on this computer, in ~/.openlauncher/secrets.json.
                </div>
                {typeof account === "string" && <div className="small warn">{account}</div>}
              </>
            )}
          </div>
        );
      })}
      </div>
      {status.active && (
        <div className="actions">
          <button onClick={() => activate(null)}>Stop using debrid</button>
          <span className="small muted">Everything then downloads directly.</span>
        </div>
      )}
    </div>
  );
}
