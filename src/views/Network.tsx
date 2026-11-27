import { useEffect, useState } from "react";
import { api, on, type Consent, type Invite, type NetworkInfo } from "../api";

export function NetworkView({ onChanged }: { onChanged: () => void }) {
  const [info, setInfo] = useState<NetworkInfo | null>(null);
  const [name, setName] = useState("");
  const [link, setLink] = useState("");
  const [invite, setInvite] = useState<Invite | null>(null);
  const [consent, setConsent] = useState<Consent>({ join: false, works_for_others: true, allow_abliterated: false });
  const [newLink, setNewLink] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);

  const load = async () => setInfo(await api.networkInfo());

  useEffect(() => {
    load();
    const t = setInterval(load, 3000);
    const un = on("net-event", load);
    return () => {
      clearInterval(t);
      un.then((f) => f());
    };
  }, []);

  const act = async (f: () => Promise<unknown>) => {
    setMsg(null);
    try {
      await f();
    } catch (e) {
      setMsg(String(e));
    }
    await load();
    onChanged();
  };

  const inspect = async () => {
    setMsg(null);
    try {
      setInvite(await api.parseInvite(link));
      setConsent({ join: false, works_for_others: true, allow_abliterated: false });
    } catch (e) {
      setMsg(String(e));
    }
  };

  if (!info) return <div className="page">Loading…</div>;

  if (!info.network) {
    return (
      <div className="page">
        <h1>Network</h1>
        {info.removed_from && <div className="notice">You were removed from “{info.removed_from}”.</div>}
        <p className="muted">
          Invite-only. Friends' PCs connect directly over encrypted QUIC, and only subtask text and answers ever cross.
        </p>
        <section className="card">
          <h3>Create a network</h3>
          <div className="row">
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Network name" aria-label="Network name" />
            <button className="primary" onClick={() => act(() => api.createNetwork(name))}>Create</button>
          </div>
        </section>
        <section className="card">
          <h3>Join with an invite link</h3>
          <div className="row">
            <input value={link} onChange={(e) => setLink(e.target.value)} placeholder="p2pclanker://join/…" aria-label="Invite link" />
            <button onClick={inspect}>Open</button>
          </div>
          {invite && (
            <div className="consent">
              <p className="small muted">Expires {new Date(invite.expires_at).toLocaleString()}</p>
              <label><input type="checkbox" checked={consent.join} onChange={(e) => setConsent({ ...consent, join: e.target.checked })} /> Join “{invite.network_name}” run by {invite.owner_name}</label>
              <label><input type="checkbox" checked={consent.works_for_others} onChange={(e) => setConsent({ ...consent, works_for_others: e.target.checked })} /> Let my PC work for other members (set hours and a GPU cap in Settings)</label>
              <label><input type="checkbox" checked={consent.allow_abliterated} onChange={(e) => setConsent({ ...consent, allow_abliterated: e.target.checked })} /> Allow abliterated models on my PC</label>
              <button className="primary" disabled={!consent.join} onClick={() => act(async () => { await api.acceptInvite(link, consent); setInvite(null); setLink(""); })}>Join network</button>
            </div>
          )}
        </section>
        {msg && <div className="error">{msg}</div>}
      </div>
    );
  }

  const n = info.network;
  return (
    <div className="page">
      <h1>{n.name}</h1>
      <p className="muted">Owner: {n.owner_name}{n.i_am_owner ? " (you)" : ""}</p>
      {n.i_am_owner && (
        <section className="card">
          <h3>Invite a friend</h3>
          <p className="small muted">One-time link, valid 48 hours. Send it privately.</p>
          <button onClick={() => act(async () => setNewLink(await api.createInvite(48)))}>Create invite link</button>
          {newLink && (
            <div className="row">
              <input readOnly value={newLink} onFocus={(e) => e.target.select()} aria-label="New invite link" />
              <button onClick={() => navigator.clipboard.writeText(newLink)}>Copy</button>
            </div>
          )}
        </section>
      )}
      <section className="card">
        <h3>Members</h3>
        <table className="models">
          <thead><tr><th>Name</th><th>State</th><th>Model</th><th>Speed</th><th /></tr></thead>
          <tbody>
            {info.peers.map((p) => (
              <tr key={p.node_id}>
                <td>
                  <span className={"dot " + (p.online ? "ok" : "off")} /> {p.display_name}
                  {p.is_self && <span className="badge">you</span>}
                  {p.is_owner && <span className="badge">owner</span>}
                </td>
                <td className="small">
                  {p.is_self ? "this PC" : !p.online ? "offline" : p.status?.busy ? "busy" : p.status?.accepting_work ? "idle, sharing" : "online, not sharing"}
                </td>
                <td className="small">{p.status?.model_id ?? (p.is_self ? "" : "–")}</td>
                <td className="small">{p.status ? `${p.status.tokens_per_sec.toFixed(0)} tok/s` : ""}</td>
                <td>
                  {n.i_am_owner && !p.is_self && (
                    <button className="danger" onClick={() => confirm(`Remove ${p.display_name}? Their PC is dropped at once.`) && act(() => api.revoke(p.node_id))}>Remove</button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
      <button className="danger" onClick={() => confirm("Leave this network?") && act(api.leave)}>Leave network</button>
      {msg && <div className="error">{msg}</div>}
      <p className="muted small">Your node ID: <code>{info.node_id}</code></p>
    </div>
  );
}
