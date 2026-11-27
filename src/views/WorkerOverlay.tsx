import { useEffect, useState } from "react";
import { on, type WorkerActivity } from "../api";

/** The only thing a worker PC ever shows about a peer's task: who, how long, how many tokens. */
export function WorkerOverlay() {
  const [job, setJob] = useState<{ requester: string; started: number } | null>(null);
  const [last, setLast] = useState<{ requester: string; tokens: number; secs: number } | null>(null);
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    const un = on<WorkerActivity>("worker-activity", (a) => {
      if (a.type === "started") setJob({ requester: a.requester, started: Date.now() });
      else {
        setJob(null);
        if (a.type === "finished") setLast({ requester: a.requester, tokens: a.tokens, secs: a.millis / 1000 });
      }
    });
    const t = setInterval(() => setNow(Date.now()), 500);
    return () => {
      un.then((f) => f());
      clearInterval(t);
    };
  }, []);

  if (job) {
    return (
      <div className="worker-pill" role="status">
        <span className="dot ok pulse" /> Working for {job.requester} · {Math.floor((now - job.started) / 1000)} s
      </div>
    );
  }
  if (last) {
    return (
      <div className="worker-pill idle" role="status" onClick={() => setLast(null)} title="Dismiss">
        Worked for {last.requester} · {last.tokens} tokens in {last.secs.toFixed(1)} s
      </div>
    );
  }
  return null;
}
