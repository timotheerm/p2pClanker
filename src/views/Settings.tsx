import { useEffect, useState } from "react";
import { api, type AppStatus, type Settings } from "../api";

export function SettingsView({ status, onChanged }: { status: AppStatus | null; onChanged: () => void }) {
  const [s, setS] = useState<Settings | null>(null);
  const [saved, setSaved] = useState<string | null>(null);

  useEffect(() => {
    api.getSettings().then(setS);
  }, []);

  if (!s) return <div className="page">Loading…</div>;

  const save = async (next: Settings) => {
    setS(next);
    setSaved(null);
    try {
      await api.saveSettings(next);
      setSaved("Saved");
    } catch (e) {
      setSaved(String(e));
    }
    onChanged();
  };

  const external = s.llm_backend.kind === "external" ? s.llm_backend : null;

  return (
    <div className="page">
      <h1>Settings</h1>
      <section className="card form">
        <label>Display name (shown as “working for …” on friends' PCs)
          <input value={s.display_name} onChange={(e) => setS({ ...s, display_name: e.target.value })} onBlur={() => save(s)} />
        </label>
        <label>Disk budget for models (GB)
          <input type="number" min={1} value={s.disk_budget_gb} onChange={(e) => setS({ ...s, disk_budget_gb: Number(e.target.value) })} onBlur={() => save(s)} />
        </label>
        <label className="check"><input type="checkbox" checked={s.local_only_default} onChange={(e) => save({ ...s, local_only_default: e.target.checked })} /> New chats are local only</label>
      </section>

      <section className="card form">
        <h3>Sharing my PC</h3>
        <label className="check"><input type="checkbox" checked={s.work_for_others} onChange={(e) => save({ ...s, work_for_others: e.target.checked })} /> Let my PC work for other members</label>
        <label className="check"><input type="checkbox" checked={s.paused} onChange={(e) => save({ ...s, paused: e.target.checked })} /> Pause sharing now</label>
        <label className="check"><input type="checkbox" checked={s.work_hours !== null} onChange={(e) => save({ ...s, work_hours: e.target.checked ? { start_hour: 9, end_hour: 23 } : null })} /> Only during these hours</label>
        {s.work_hours && (
          <div className="row">
            <input type="number" min={0} max={23} value={s.work_hours.start_hour} aria-label="Start hour" onChange={(e) => save({ ...s, work_hours: { ...s.work_hours!, start_hour: Number(e.target.value) } })} />
            <span>to</span>
            <input type="number" min={0} max={23} value={s.work_hours.end_hour} aria-label="End hour" onChange={(e) => save({ ...s, work_hours: { ...s.work_hours!, end_hour: Number(e.target.value) } })} />
          </div>
        )}
        <label>Max share of time on others' work: {s.max_gpu_percent}%
          <input type="range" min={10} max={100} step={10} value={s.max_gpu_percent} onChange={(e) => setS({ ...s, max_gpu_percent: Number(e.target.value) })} onMouseUp={() => save(s)} onKeyUp={() => save(s)} />
        </label>
        <p className="muted small">Your own chats always come first: peer work is refused while you are chatting.</p>
        <label className="check"><input type="checkbox" checked={s.allow_abliterated} onChange={(e) => save({ ...s, allow_abliterated: e.target.checked })} /> Allow abliterated models on this PC</label>
      </section>

      <section className="card form">
        <h3>Model engine</h3>
        <label className="check"><input type="radio" name="be" checked={!external} onChange={() => save({ ...s, llm_backend: { kind: "managed" } })} /> Bundled llama.cpp (recommended)</label>
        <label className="check"><input type="radio" name="be" checked={!!external} onChange={() => save({ ...s, llm_backend: { kind: "external", base_url: "http://127.0.0.1:11434/v1", model: "llama3.1:8b" } })} /> An OpenAI-compatible server I run (e.g. Ollama)</label>
        {external && (
          <div className="row">
            <input value={external.base_url} aria-label="Server URL" onChange={(e) => setS({ ...s, llm_backend: { ...external, base_url: e.target.value } })} onBlur={() => save(s)} />
            <input value={external.model} aria-label="Model name" onChange={(e) => setS({ ...s, llm_backend: { ...external, model: e.target.value } })} onBlur={() => save(s)} />
          </div>
        )}
        <p className="muted small">{status?.engine.message}{status?.engine.llama_server ? ` · llama-server: ${status.engine.llama_server}` : ""}</p>
      </section>

      <section className="card form">
        <h3>Privacy</h3>
        <label className="check"><input type="checkbox" checked={s.crash_reports} onChange={(e) => save({ ...s, crash_reports: e.target.checked })} /> Save crash reports locally (config/crash, never uploaded; applies after restart)</label>
        <p className="muted small">All your data lives in <code>{status?.data_dir}</code>.</p>
      </section>
      {saved && <p className="muted small">{saved}</p>}
    </div>
  );
}
