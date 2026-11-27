# AGENTS.md

Guidance for people and AI agents working on this repo. Read `README.md` first for what
the app does; this file is about how to change it safely.

## Layout

| Path | What |
| --- | --- |
| `crates/clanker-core/` | All logic. Rust library, no UI. Start here. |
| `crates/clanker-core/src/app.rs` | `Core`: wires settings, hardware, models, sidecar, node and chats together. |
| `crates/clanker-core/tests/mesh.rs` | Three real iroh nodes on loopback with scripted models. The main safety net. |
| `crates/clanker-core/tests/live.rs` | `#[ignore]`d checks against real models (download, chat, Ollama team task). |
| `src-tauri/` | Thin Tauri 2 shell: one `#[tauri::command]` per `Core` method, plus event forwarding. |
| `src/` | React UI (Vite, TypeScript). `api.ts` mirrors the command and event types. |
| `registry/` | `registry.json` (edit this), `registry.signed.json` (generated), `publisher.pub`. |
| `scripts/` | Pinned llama.cpp download scripts. |

## Commands

```powershell
cargo test --workspace                 # must pass before any commit
npm test; npm run build                # UI tests and type-check
cargo run -p clanker-core --example profile   # print this PC's hardware and model ranking
npm run tauri dev                      # run the app (needs scripts/fetch-llama-server.ps1 once)
```

Use `CLANKER_HOME=<dir>` to run the app or tests against a throwaway data folder instead of
`Documents/ClankerNetwork`.

## Invariants (do not break)

1. **Workers never persist, log or display subtask text.** No `tracing`/`println!` of
   `SubtaskSpec.text`, prompts or answers in `worker.rs`, `node.rs` or `sidecar.rs`.
   llama-server stdout/stderr stay discarded. `WorkerActivity` carries name, timer and
   token count only. `mesh.rs` checks a worker's whole data folder for the prompt.
2. **One inference call on the wire.** `proto::Request::RunSubtask` is text in, text out.
   Do not add tool calls, file access, shell or code execution to the peer API.
3. **Membership is owner-signed.** Every list change goes through `NetworkState` methods
   that verify or sign with the owner key; `handle()` in `node.rs` rejects non-members on
   every request except `Join`, and revoked IDs are dropped on connect.
4. **Abliterated is opt-in on both ends.** A PC only gets `needs_abliterated` work if its
   owner opted in and its model is an abliterated variant; the requester must also opt in.
5. **Downloads are hash-checked against the signed registry** before use, and the old model
   is deleted only after the new one passes its smoke test.
6. **Never install or apply gpu-unlock**, and never add code that does. The app only reads
   its state and links to the upstream guide.
7. **Model output is untrusted.** The UI renders it through `renderMarkdown` (DOMPurify);
   the merge prompt marks worker pieces as untrusted.
8. **No llama.cpp RPC between peers**: its server is insecure on open networks.

## Changing the model registry

1. Edit `registry/registry.json`. Take `size_bytes` and `sha256` from the Hugging Face API
   (`https://huggingface.co/api/models/<repo>/tree/main`, field `lfs.oid`), never by guess.
   Bump `version`.
2. Re-sign: `cargo run -p clanker-core --bin sign-registry`. The signing key is
   `.secrets/registry-signing.key` (git-ignored, kept only on the maintainer's PC). Never
   commit it. Without the key you cannot publish a registry the app will accept.
3. `cargo test -p clanker-core -- registry picker` and commit both JSON files.

If the key is lost, generate a new one with `--init`; that changes `registry/publisher.pub`,
which is compiled in, so old app builds will stop accepting new registries.

## Known gaps and good next steps

- Cross-home connectivity (iroh relays and NAT traversal) is untested between two real networks.
- Auto-update is not wired up (needs `tauri-plugin-updater`, an update server and a signing key).
- The "off-topic" check is a heuristic (refusal and injection phrases), not a semantic check.
- "Max GPU %" is a duty cycle on peer work, not a hardware utilisation cap.
- The llama-server process is bound to 127.0.0.1 but not OS-sandboxed from the network.
- One model per PC is loaded at a time; the coordinator/worker/coder/summariser roles
  exist in the registry but the app installs one model for all of them.
- macOS builds are untested; GPU detection there is a rough estimate.
- Quality scores in the registry are hand-set estimates from public benchmarks.

## Style

- Rust: `cargo fmt`, errors via `anyhow` with context that a user can read in the UI.
- Keep `src-tauri` thin: put logic in `clanker-core` so it can be tested without a window.
- Add a test next to every behaviour change; network behaviour goes in `tests/mesh.rs`.
- UI copy is short, plain sentences; no prompt text is ever shown on a worker's screen.
