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

  // Rendered inside the Settings page's .grid2: one cell per provider, side by side.
  return (
    <>
      {(["realdebrid", "torbox"] as Provider[]).map((p) => {
        const linked = p === "realdebrid" ? status.realdebridLinked : status.torboxLinked;
        const account = accounts[p];
        return (
          <div key={p} className="debrid-cell">
            {linked ? (
              <>
                <div className="inline">
                  <div className="field">
                    <span>{PROVIDER_LABEL[p]}</span>
                    <div className="pick acct">
                      <span>
                        {typeof account === "string" ? (
                          "Linked"
                        ) : account ? (
                          <>
                            {account.user} · {account.premium ? "premium" : "not premium"}
                            {account.expires && ` · until ${new Date(account.expires).toLocaleDateString()}`}
                          </>
                        ) : (
                          "Checking account…"
                        )}
                      </span>
                    </div>
                  </div>
                  {status.active === p ? (
                    <span className="status ok">In use</span>
                  ) : (
                    <button onClick={() => activate(p)}>Use this</button>
                  )}
                  <button onClick={() => unlink(p)}>Unlink</button>
                </div>
                {typeof account === "string" && <span className="note warn">{account}</span>}
                {typeof account === "object" && account && !account.premium && (
                  <span className="note warn">This account is not premium.</span>
                )}
              </>
            ) : (
              <>
                <div className="inline">
                  <label className="field">
                    <span>{PROVIDER_LABEL[p]}</span>
                    <input
                      type="password"
                      autoComplete="off"
                      placeholder={`${PROVIDER_LABEL[p]} API token`}
                      value={tokens[p]}
                      onChange={(e) => setTokens((t) => ({ ...t, [p]: e.target.value }))}
                      onKeyDown={(e) => e.key === "Enter" && tokens[p] && link(p)}
                    />
                  </label>
                  <button className="main" disabled={!tokens[p] || busy === p} onClick={() => link(p)}>
                    {busy === p ? "Checking…" : "Link"}
                  </button>
                </div>
                <span className="note">
                  Get your token at{" "}
                  <a href="#" onClick={(e) => { e.preventDefault(); openUrl(TOKEN_PAGE[p]); }}>
                    {TOKEN_PAGE[p].replace("https://", "")}
                  </a>
                  {p === "torbox" && " (API key section)"}.
                </span>
                {typeof account === "string" && <span className="note warn">{account}</span>}
              </>
            )}
          </div>
        );
      })}
      {status.active && (
        <div className="actions wide">
          <button onClick={() => activate(null)}>Stop using debrid</button>
          <span className="note">Everything then downloads directly.</span>
        </div>
      )}
    </>
  );
}
