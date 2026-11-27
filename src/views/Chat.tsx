import { useEffect, useRef, useState } from "react";
import { api, on, type AppStatus, type Conversation, type TeamEvent } from "../api";
import { describeTeamEvent, renderMarkdown } from "../markdown";

interface Props {
  chatId: string | null;
  status: AppStatus | null;
  onNewChat: () => void;
  onChanged: () => void;
  openModels: () => void;
}

export function ChatView({ chatId, status, onNewChat, onChanged, openModels }: Props) {
  const [chat, setChat] = useState<Conversation | null>(null);
  const [input, setInput] = useState("");
  const [streaming, setStreaming] = useState<string | null>(null);
  const [progress, setProgress] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [abliterated, setAbliterated] = useState(false);
  const [allowAbl, setAllowAbl] = useState(false);
  const bottom = useRef<HTMLDivElement>(null);
  const busy = streaming !== null;

  useEffect(() => {
    setError(null);
    setStreaming(null);
    if (chatId) api.loadChat(chatId).then(setChat);
    else setChat(null);
    api.getSettings().then((s) => setAllowAbl(s.allow_abliterated));
  }, [chatId]);

  useEffect(() => {
    const un = [
      on<{ chat_id: string; token: string }>("chat-token", (p) => {
        if (p.chat_id === chatId) setStreaming((s) => (s ?? "") + p.token);
      }),
      on<{ chat_id: string; event: TeamEvent }>("team-event", (p) => {
        if (p.chat_id === chatId) setProgress((x) => [...x.slice(-5), describeTeamEvent(p.event)]);
      }),
    ];
    return () => un.forEach((p) => p.then((f) => f()));
  }, [chatId]);

  useEffect(() => bottom.current?.scrollIntoView({ behavior: "smooth" }), [chat?.messages.length, streaming]);

  const send = async () => {
    const text = input.trim();
    if (!text || !chat || busy) return;
    setInput("");
    setError(null);
    setProgress([]);
    setChat({ ...chat, messages: [...chat.messages, { role: "user", content: text, at: new Date().toISOString() }] });
    setStreaming("");
    try {
      await api.send(chat.id, text, abliterated);
    } catch (e) {
      setError(String(e));
    }
    setStreaming(null);
    setChat(await api.loadChat(chat.id));
    onChanged();
  };

  const toggleLocal = async () => {
    if (!chat) return;
    setChat(await api.setLocalOnly(chat.id, !chat.local_only));
    onChanged();
  };

  if (!chat) {
    return (
      <div className="empty">
        <h1>What can I help with?</h1>
        <p className="muted">Everything runs on your own PC{status?.network_name ? ", with help from your network" : ""}.</p>
        {status && !status.engine.ready && (
          <p className="notice">
            No model is running yet: {status.engine.message}. <button className="link" onClick={openModels}>Open Models</button>
          </p>
        )}
        <button className="primary" onClick={onNewChat}>Start a chat</button>
      </div>
    );
  }

  return (
    <div className="chat">
      <header className="chat-head">
        <h2 title={chat.title}>{chat.title || "New chat"}</h2>
        <label className="toggle" title="When on, this chat's prompts never leave this PC">
          <input type="checkbox" checked={chat.local_only} onChange={toggleLocal} /> Local only
        </label>
      </header>
      <div className="messages">
        {chat.messages.map((m, i) => (
          <article key={i} className={"msg " + m.role}>
            {m.role === "assistant" ? (
              <div className="md" dangerouslySetInnerHTML={{ __html: renderMarkdown(m.content) }} />
            ) : (
              <div className="plain">{m.content}</div>
            )}
            {m.role === "assistant" && (m.model || m.helpers?.length) && (
              <div className="meta">
                {m.model}
                {m.helpers && m.helpers.length > 0 && <> · helped by {m.helpers.join(", ")}</>}
              </div>
            )}
          </article>
        ))}
        {busy && (
          <article className="msg assistant">
            {streaming ? (
              <div className="md" dangerouslySetInnerHTML={{ __html: renderMarkdown(streaming) }} />
            ) : (
              <div className="thinking">Thinking…</div>
            )}
            {progress.length > 0 && (
              <ul className="progress">{progress.map((p, i) => <li key={i}>{p}</li>)}</ul>
            )}
          </article>
        )}
        {error && <div className="error">{error}</div>}
        <div ref={bottom} />
      </div>
      <footer className="composer">
        <textarea
          value={input}
          placeholder={status?.engine.ready || status?.network_name ? "Message p2pClanker…" : "Load a model first (Models)"}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              send();
            }
          }}
          rows={3}
          aria-label="Message"
        />
        <div className="composer-row">
          {allowAbl && !chat.local_only && (
            <label className="toggle small" title="Ask only opted-in PCs with abliterated models">
              <input type="checkbox" checked={abliterated} onChange={(e) => setAbliterated(e.target.checked)} /> Abliterated workers
            </label>
          )}
          <span className="muted small">{chat.local_only ? "Stays on this PC" : status?.network_name ? "May use your network" : "This PC only"}</span>
          <button className="primary" onClick={send} disabled={busy || !input.trim()}>Send</button>
        </div>
      </footer>
    </div>
  );
}
