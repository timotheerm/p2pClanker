# p2pClanker

A local desktop chat app that runs open models on your own PC and, when invited friends
are online, splits a task across their PCs: the strongest one coordinates and the rest
work as agents. It works fully offline on one PC; the network is a bonus, not a dependency.

- Claude-like chat UI on local models: no cloud API, no per-token cost.
- Picks the best model your PC can run from its RAM and VRAM, and keeps one copy on disk.
- Pools friends' PCs over an invite-only, end-to-end encrypted network ([iroh](https://github.com/n0-computer/iroh)).
- Workers return text only, never run code, and never show or store the prompt.

## Quick start (Windows)

You need Rust (stable, MSVC), Node 20+ and the WebView2 runtime (built into Windows 11).

```powershell
npm install
powershell -ExecutionPolicy Bypass -File scripts/fetch-llama-server.ps1   # pinned llama.cpp build (Vulkan), SHA-256 checked
npm run tauri dev
```

On Linux use `scripts/fetch-llama-server.sh` and install the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).
NVIDIA users can fetch the CUDA build with `-Flavor cuda-12.4`.

Then open **Models**, download the model marked *best pick*, and start chatting. To use a
model server you already run (for example Ollama at `http://127.0.0.1:11434/v1`), pick
*An OpenAI-compatible server I run* in **Settings**.

Build an installer with `npm run tauri build` (NSIS and MSI on Windows, deb and AppImage
on Linux). The `src-tauri/binaries/` folder (llama-server) is bundled into it.

## Where your data lives

Everything is in one folder you can open, back up or delete:
`Documents/ClankerNetwork/` (override with the `CLANKER_HOME` environment variable).

| Path | Holds |
| --- | --- |
| `convo/` | One JSON file per chat (messages, model used, which peers helped) |
| `models/` | The model files currently in use, nothing else |
| `config/hardware.json` | Cached PC specs, benchmark and GPU unlock state |
| `config/network.json` | Node identity key, network membership, peer address hints |
| `config/settings.json` | Your settings |
| `config/models.json` | Which model file serves which role |
| `config/registry-cache.json` | Last verified model registry |

## How it works

```
React UI (Tauri webview)
   │ commands / events
Core service (Rust, crates/clanker-core)
   ├─ hardware profiler + gpu-unlock status      hardware.rs, gpu_unlock.rs
   ├─ signed registry, picker, model manager     registry.rs, picker.rs, models.rs
   ├─ llama.cpp sidecar (127.0.0.1 only)         sidecar.rs, llm.rs
   ├─ network node (iroh QUIC, ALPN p2pclanker/1) node.rs, proto.rs, membership.rs
   ├─ worker service (run_subtask for members)   worker.rs
   └─ election + team task planner               election.rs, team.rs
```

**Models.** A curated registry (`registry/registry.json`) is signed with the publisher's
Ed25519 key and verified against the key compiled into the app. The picker filters to
models whose `min_vram_gb` fits usable VRAM (or, CPU-only, whose file fits in RAM with
4 GB spare), ranks by `quality_score`, and breaks ties on estimated tokens/sec. Replacing a
model downloads to a `.part` file while hashing, checks the SHA-256, runs a one-prompt smoke
test, and only then deletes the old file. A disk budget (default 50 GB) caps `models/`.

**Hardware.** First run records CPU, cores, RAM, OS and each GPU (name, VRAM, driver,
backends); a 20-second benchmark measures real tokens/sec once a model is loaded. Each
launch compares a fingerprint (GPU names, VRAM, drivers, RAM) and re-profiles only on change.

**GPU unlock.** The app reports, never installs, [zagitta/gpu-unlock](https://github.com/zagitta/gpu-unlock).
On Linux it reads `/proc/modules`, `/proc/cmdline` and the kernel log to show *applied*,
*not applied* or *applied but reset* per NVIDIA GPU, with the support table from the
design (RTX 30 stable, RTX 20/40 experimental, RTX 50 hidden, laptops warned). On Windows
the option is hidden. The expected gain for llama.cpp GGUF models is small.

**Network.** One person creates a network and owns it. Invites are one-time
`p2pclanker://join/…` links (48 hours by default) holding the network ID, the owner's node
ID and a secret. Accepting shows a consent screen (join, work for others, allow
abliterated models). The owner signs a membership list every node keeps; removing a member
signs a revocation list that is pushed to everyone at once, and nodes drop revoked IDs.
Every node sends a status heartbeat every 10 seconds (model, VRAM, tokens/sec, busy,
opt-ins, name, never prompt content).

**Team tasks.** For each message, the requester scores every online idle PC plus itself:
`score = quality × tokens/sec × uptime factor`, ties to the lowest node ID. The strongest
writes a JSON plan of independent subtasks; each worker gets only its own subtask text;
answers are checked (empty, over budget, refusal or injection-looking) and retried on
another worker up to twice, then done by the coordinator; the coordinator merges. If the
coordinator drops, the next best takes over the unfinished step. Simple questions skip
the plan. Chats marked **Local only** never leave the PC.

**Privacy and safety.** The peer API has one inference call,
`run_subtask(text, params) -> text`: no tools, no files, no shell. Subtask text lives in
memory only; llama-server output is discarded, nothing is logged, and the worker UI shows
only "Working for &lt;name&gt;", a timer and a token count. Worker output is treated as untrusted
text. Owners set work hours, a time-share cap ("max GPU %", enforced as a duty cycle), and a
pause switch; their own chats always come first. llama.cpp RPC is never used between peers.
The one limit that can't be removed: a worker's CPU has to read its subtask to answer it.

## Tests

```powershell
cargo test --workspace        # unit tests + a 3-node iroh mesh test (invite, heartbeat, team task, revoke)
npm test                      # UI helpers (Markdown sanitising)
npm run build                 # type-check and bundle the UI
cargo test -p clanker-core --test live -- --ignored --nocapture   # real llama.cpp download + chat (needs internet)
```

Set `CLANKER_LIVE_OLLAMA_MODEL=gemma3:4b` to also run a live two-node team task through Ollama.

## Status against the v1 design

| Milestone | State |
| --- | --- |
| 1. Solo chat | Done: chat UI, streaming, chats saved to `convo/`, llama.cpp sidecar with restart |
| 2. Hardware and models | Done: profile, fingerprint recheck, benchmark, signed registry, picker, verified download, smoke test, old-model deletion, GPU unlock panel |
| 3. Invites and mesh | Done and tested on loopback; across homes uses iroh's relays and discovery but has not been tried between two real networks yet |
| 4. Team tasks | Done: election, planner, `run_subtask`, checks, retries, merge, coordinator fail-over, "working for" screen |
| 5. Hardening | Partly: work hours, duty-cycle cap, pause, abliterated opt-in end to end, output checks, local crash reports, installers. Not done: auto-update (needs an update server and signing key) |

Choices made where the design left questions open: Tauri, bundled llama.cpp, only the
owner invites, a per-chat *Local only* switch, Windows and Linux first. See `AGENTS.md`
for known gaps.

## License

MIT for this project. llama.cpp (MIT) and the models keep their own licenses.
