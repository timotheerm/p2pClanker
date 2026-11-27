// Typed wrappers over the Tauri commands in src-tauri/src/main.rs.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Role = "system" | "user" | "assistant";
export interface Message {
  role: Role;
  content: string;
  at: string;
  model?: string;
  helpers?: string[];
}
export interface Conversation {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  model: string | null;
  local_only: boolean;
  peers_helped: string[];
  messages: Message[];
}
export interface ConversationSummary {
  id: string;
  title: string;
  updated_at: string;
  message_count: number;
  local_only: boolean;
}
export interface ActiveModel {
  id: string;
  name: string;
  quality: number;
  backend: string;
  abliterated: boolean;
}
export interface EngineState {
  ready: boolean;
  model: ActiveModel | null;
  message: string;
  llama_server: string | null;
}
export interface AppStatus {
  engine: EngineState;
  hardware_summary: string;
  node_id: string;
  display_name: string;
  data_dir: string;
  registry_source: "network" | "cache" | "bundled";
  network_name: string | null;
}
export interface Gpu {
  name: string;
  vendor: string;
  vram_gb: number;
  driver: string;
  backends: string[];
  integrated: boolean;
}
export interface GpuUnlockStatus {
  gpu: string;
  series: string;
  support: "stable" | "experimental" | "not_supported" | "not_applicable";
  laptop: boolean;
  state: "applied" | "not_applied" | "applied_but_reset" | "unknown";
  show_option: boolean;
  advice: string;
  guide_url: string;
}
export interface HardwareProfile {
  cpu: string;
  cores: number;
  threads: number;
  ram_gb: number;
  os: string;
  gpus: Gpu[];
  fingerprint: string;
  profiled_at: string;
  benchmark: { tokens_per_sec: number; model_id: string; measured_at: string } | null;
  gpu_unlock: GpuUnlockStatus[];
}
export interface ModelEntry {
  id: string;
  name: string;
  variant: "standard" | "abliterated";
  quant: string;
  size_bytes: number;
  min_vram_gb: number;
  min_ram_gb: number;
  context_len: number;
  quality_score: number;
  roles: string[];
}
export interface Candidate {
  model: ModelEntry;
  fits: boolean;
  reason: string;
  on_gpu: boolean;
  est_tokens_per_sec: number;
}
export interface InstalledModels {
  roles: Record<string, string>;
  files: Record<string, { model_id: string; file_name: string; size_bytes: number }>;
}
export type LlmBackend = { kind: "managed" } | { kind: "external"; base_url: string; model: string };
export interface Settings {
  display_name: string;
  disk_budget_gb: number;
  pinned_model: string | null;
  work_for_others: boolean;
  work_hours: { start_hour: number; end_hour: number } | null;
  max_gpu_percent: number;
  paused: boolean;
  allow_abliterated: boolean;
  local_only_default: boolean;
  llm_backend: LlmBackend;
  registry_url: string;
  crash_reports: boolean;
}
export interface PeerStatus {
  display_name: string;
  model_id: string | null;
  model_quality: number;
  tokens_per_sec: number;
  busy: boolean;
  accepting_work: boolean;
  allow_abliterated: boolean;
}
export interface PeerView {
  node_id: string;
  display_name: string;
  online: boolean;
  is_self: boolean;
  is_owner: boolean;
  status: PeerStatus | null;
  last_seen_secs: number | null;
}
export interface NetworkInfo {
  node_id: string;
  network: { network_id: string; name: string; owner_name: string; i_am_owner: boolean } | null;
  peers: PeerView[];
  removed_from: string | null;
}
export interface Invite {
  network_id: string;
  network_name: string;
  owner_id: string;
  owner_name: string;
  expires_at: string;
}
export interface Consent {
  join: boolean;
  works_for_others: boolean;
  allow_abliterated: boolean;
}
export type TeamEvent =
  | { type: "elected"; coordinator: string; workers: string[] }
  | { type: "planning"; by: string }
  | { type: "planned"; subtasks: number }
  | { type: "subtask_started"; index: number; worker: string }
  | { type: "subtask_retry"; index: number; worker: string; reason: string }
  | { type: "subtask_done"; index: number; worker: string; tokens: number }
  | { type: "merging"; by: string }
  | { type: "coordinator_failover"; from: string; to: string };
export type WorkerActivity =
  | { type: "started"; job: number; requester: string }
  | { type: "finished"; job: number; requester: string; tokens: number; millis: number }
  | { type: "failed"; job: number; requester: string };

export const api = {
  status: () => invoke<AppStatus>("app_status"),
  listChats: () => invoke<ConversationSummary[]>("list_chats"),
  loadChat: (id: string) => invoke<Conversation | null>("load_chat", { id }),
  newChat: () => invoke<Conversation>("new_chat"),
  deleteChat: (id: string) => invoke<void>("delete_chat", { id }),
  setLocalOnly: (id: string, localOnly: boolean) => invoke<Conversation>("set_local_only", { id, localOnly }),
  send: (chatId: string, text: string, abliterated: boolean) =>
    invoke<Message>("send_message", { chatId, text, abliterated }),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  hardware: () => invoke<HardwareProfile>("get_hardware"),
  reprofile: () => invoke<HardwareProfile>("reprofile"),
  benchmark: () => invoke<{ tokens_per_sec: number }>("run_benchmark"),
  recommendations: () => invoke<Candidate[]>("recommendations"),
  autoPick: () => invoke<Candidate | null>("auto_pick"),
  installed: () => invoke<InstalledModels>("installed_models"),
  refreshRegistry: () => invoke<string>("refresh_registry"),
  install: (modelId: string) => invoke<void>("install_model", { modelId }),
  restartEngine: () => invoke<EngineState>("restart_engine"),
  networkInfo: () => invoke<NetworkInfo>("network_info"),
  createNetwork: (name: string) => invoke<void>("create_network", { name }),
  createInvite: (hours: number) => invoke<string>("create_invite", { hours }),
  parseInvite: (link: string) => invoke<Invite>("parse_invite", { link }),
  acceptInvite: (link: string, consent: Consent) => invoke<void>("accept_invite", { link, consent }),
  revoke: (nodeId: string) => invoke<void>("revoke_member", { nodeId }),
  leave: () => invoke<void>("leave_network"),
};

export function on<T>(event: string, cb: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(event, (e) => cb(e.payload));
}

export const gb = (bytes: number) => (bytes / 1024 ** 3).toFixed(1) + " GB";
