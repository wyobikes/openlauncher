import { open } from "@tauri-apps/plugin-dialog";
import { ExeCandidate, formatBytes } from "../api";

/** Pick a game executable: suggestions found by scanning, or browse for any file. */
export default function ExePicker({
  value,
  onChange,
  candidates,
  baseDir,
}: {
  value: string;
  onChange: (path: string) => void;
  candidates: ExeCandidate[];
  baseDir?: string;
}) {
  const browse = async () => {
    const picked = await open({
      multiple: false,
      directory: false,
      defaultPath: baseDir,
      filters: [{ name: "Windows programs", extensions: ["exe", "EXE", "bat", "msi"] }],
    });
    if (typeof picked === "string") onChange(picked);
  };

  const rel = (p: string) => (baseDir && p.startsWith(baseDir) ? p.slice(baseDir.length + 1) : p);
  const inList = candidates.some((c) => c.path === value);

  return (
    <div className="exe-picker">
      <div className="row">
        <select value={inList ? value : ""} onChange={(e) => e.target.value && onChange(e.target.value)}>
          {!inList && <option value="">{value ? rel(value) : "Choose an executable…"}</option>}
          {candidates.map((c) => (
            <option key={c.path} value={c.path}>
              {rel(c.path)} · {formatBytes(c.size)}
              {c.installer ? " · installer" : ""}
            </option>
          ))}
        </select>
        <button onClick={browse}>Browse…</button>
      </div>
      {candidates.length === 0 && <div className="small muted">No .exe files found. Use Browse to pick one.</div>}
    </div>
  );
}
