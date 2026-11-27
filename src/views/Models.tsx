import { useEffect, useState } from "react";
import { api, gb, on, type Candidate, type HardwareProfile, type InstalledModels } from "../api";

export function ModelsView({ onChanged }: { onChanged: () => void }) {
  const [hw, setHw] = useState<HardwareProfile | null>(null);
  const [cands, setCands] = useState<Candidate[]>([]);
  const [installed, setInstalled] = useState<InstalledModels | null>(null);
  const [best, setBest] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [progress, setProgress] = useState<{ downloaded: number; total: number } | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = async () => {
    setHw(await api.hardware());
    setCands(await api.recommendations());
    setInstalled(await api.installed());
    setBest((await api.autoPick())?.model.id ?? null);
  };

  useEffect(() => {
    load();
    const un = on<{ downloaded: number; total: number }>("model-progress", setProgress);
    const un2 = on("hardware-changed", load);
    return () => {
      un.then((f) => f());
      un2.then((f) => f());
    };
  }, []);

  const current = installed?.roles["coordinator"];

  const install = async (id: string) => {
    setBusy(id);
    setMsg(null);
    setProgress(null);
    try {
      await api.install(id);
      setMsg("Installed and running. The old model file was removed.");
    } catch (e) {
      setMsg(String(e));
    }
    setBusy(null);
    setProgress(null);
    await load();
    onChanged();
  };

  const run = async (label: string, f: () => Promise<unknown>) => {
    setBusy(label);
    setMsg(null);
    try {
      await f();
    } catch (e) {
      setMsg(String(e));
    }
    setBusy(null);
    await load();
    onChanged();
  };

  return (
    <div className="page">
      <h1>Models</h1>
      {hw && (
        <section className="card">
          <h3>This PC</h3>
          <p>
            {hw.cpu} · {hw.cores} cores / {hw.threads} threads · {hw.ram_gb.toFixed(0)} GB RAM · {hw.os}
          </p>
          <ul>
            {hw.gpus.map((g, i) => (
              <li key={i}>
                {g.name} · {g.vram_gb.toFixed(0)} GB {g.integrated ? "(integrated, not used)" : ""} · driver {g.driver} ·{" "}
                {g.backends.join(", ")}
              </li>
            ))}
            {hw.gpus.length === 0 && <li>No GPU found: models run on the CPU.</li>}
          </ul>
          <p className="muted small">
            {hw.benchmark
              ? `Measured ${hw.benchmark.tokens_per_sec.toFixed(1)} tokens/sec on ${hw.benchmark.model_id}.`
              : "No benchmark yet (runs automatically once a model is loaded)."}
          </p>
          <div className="row">
            <button disabled={!!busy} onClick={() => run("profile", api.reprofile)}>Re-check hardware</button>
            <button disabled={!!busy} onClick={() => run("bench", api.benchmark)}>
              {busy === "bench" ? "Benchmarking (20 s)…" : "Run benchmark"}
            </button>
            <button disabled={!!busy} onClick={() => run("registry", api.refreshRegistry)}>Refresh model list</button>
          </div>
        </section>
      )}

      {hw && hw.gpu_unlock.length > 0 && (
        <section className="card">
          <h3>GPU unlock (gpu-unlock)</h3>
          {hw.gpu_unlock.map((u, i) => (
            <div key={i} className="unlock">
              <strong>{u.gpu}</strong> · {u.series} · status: {u.state.replaceAll("_", " ")}
              <p className="small">{u.advice}</p>
              {u.show_option && (
                <a href={u.guide_url} target="_blank" rel="noreferrer">Install guide (manual, needs root)</a>
              )}
            </div>
          ))}
        </section>
      )}

      {msg && <div className="notice">{msg}</div>}
      {busy && progress && (
        <div className="progressbar" role="progressbar" aria-valuenow={progress.downloaded} aria-valuemax={progress.total}>
          <div style={{ width: `${(100 * progress.downloaded) / Math.max(progress.total, 1)}%` }} />
          <span>{gb(progress.downloaded)} / {gb(progress.total)}</span>
        </div>
      )}

      <section className="card">
        <h3>Recommended for this PC</h3>
        <table className="models">
          <thead>
            <tr><th>Model</th><th>Size</th><th>Quality</th><th>Speed (est.)</th><th>Fit</th><th /></tr>
          </thead>
          <tbody>
            {cands.map((c) => (
              <tr key={c.model.id} className={c.fits ? "" : "dim"}>
                <td>
                  {c.model.name}
                  {c.model.id === best && <span className="badge">best pick</span>}
                  {c.model.variant === "abliterated" && <span className="badge warn">abliterated</span>}
                </td>
                <td>{gb(c.model.size_bytes)}</td>
                <td>{c.model.quality_score}</td>
                <td>~{c.est_tokens_per_sec.toFixed(0)} tok/s</td>
                <td className="small">{c.reason}</td>
                <td>
                  {current === c.model.id ? (
                    <span className="badge ok">in use</span>
                  ) : (
                    <button disabled={!!busy || !c.fits} onClick={() => install(c.model.id)}>
                      {busy === c.model.id ? "Downloading…" : current ? "Switch" : "Download"}
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="muted small">
          Downloads are checked against the SHA-256 in the signed registry and smoke-tested before the old model is deleted.
        </p>
      </section>
    </div>
  );
}
