import { useCallback, useEffect, useState } from "react";
import { api, on, type AppStatus, type ConversationSummary } from "./api";
import { ChatView } from "./views/Chat";
import { ModelsView } from "./views/Models";
import { NetworkView } from "./views/Network";
import { SettingsView } from "./views/Settings";
import { WorkerOverlay } from "./views/WorkerOverlay";

type View = "chat" | "models" | "network" | "settings";

export function App() {
  const [view, setView] = useState<View>("chat");
  const [chats, setChats] = useState<ConversationSummary[]>([]);
  const [chatId, setChatId] = useState<string | null>(null);
  const [status, setStatus] = useState<AppStatus | null>(null);

  const refreshChats = useCallback(async () => setChats(await api.listChats()), []);
  const refreshStatus = useCallback(async () => setStatus(await api.status()), []);

  useEffect(() => {
    refreshChats();
    refreshStatus();
    const t = setInterval(refreshStatus, 5000);
    const un = [on("engine-changed", refreshStatus), on("net-event", refreshStatus)];
    return () => {
      clearInterval(t);
      un.forEach((p) => p.then((f) => f()));
    };
  }, [refreshChats, refreshStatus]);

  const newChat = async () => {
    const c = await api.newChat();
    await refreshChats();
    setChatId(c.id);
    setView("chat");
  };

  const removeChat = async (id: string) => {
    if (!confirm("Delete this chat? This removes its file from your convo folder.")) return;
    await api.deleteChat(id);
    if (chatId === id) setChatId(null);
    refreshChats();
  };

  return (
    <div className="app">
      <aside className="sidebar">
        <div className="brand">
          <span className="logo" aria-hidden>◆</span> p2pClanker
        </div>
        <button className="primary wide" onClick={newChat}>+ New chat</button>
        <nav className="chats" aria-label="Chats">
          {chats.length === 0 && <p className="muted small">No chats yet.</p>}
          {chats.map((c) => (
            <div key={c.id} className={"chat-item" + (c.id === chatId && view === "chat" ? " active" : "")}>
              <button className="link" onClick={() => { setChatId(c.id); setView("chat"); }} title={c.title}>
                {c.local_only && <span title="Local only" aria-label="Local only">🔒 </span>}
                {c.title || "New chat"}
              </button>
              <button className="icon" onClick={() => removeChat(c.id)} aria-label={`Delete ${c.title}`}>×</button>
            </div>
          ))}
        </nav>
        <nav className="tabs" aria-label="Sections">
          {(["models", "network", "settings"] as View[]).map((v) => (
            <button key={v} className={"tab" + (view === v ? " active" : "")} onClick={() => setView(v)}>
              {v === "models" ? "Models" : v === "network" ? "Network" : "Settings"}
            </button>
          ))}
        </nav>
        <div className="engine small">
          <span className={"dot " + (status?.engine.ready ? "ok" : "warn")} />
          {status ? (status.engine.ready ? status.engine.model?.name : "No model") : "Starting…"}
          {status?.network_name && <div className="muted">Network: {status.network_name}</div>}
        </div>
      </aside>
      <main className="main">
        {view === "chat" && (
          <ChatView chatId={chatId} status={status} onNewChat={newChat} onChanged={refreshChats} openModels={() => setView("models")} />
        )}
        {view === "models" && <ModelsView onChanged={refreshStatus} />}
        {view === "network" && <NetworkView onChanged={refreshStatus} />}
        {view === "settings" && <SettingsView status={status} onChanged={refreshStatus} />}
      </main>
      <WorkerOverlay />
    </div>
  );
}
