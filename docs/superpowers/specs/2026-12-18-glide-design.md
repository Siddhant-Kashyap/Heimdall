# Glide — Design Spec (Linux v1)

**Date:** 2026-12-18
**Status:** Approved in brainstorming, pending written-spec review
**Working name:** Glide (rename freely)

## 1. Goal

A voice-first desktop agent for Linux, similar in spirit to OpenAI's Skydive (launched 2026-12-14, Mac-only, cloud-only, Pro tier). The user presses a hotkey (or says a wake word), speaks a command, and an AI agent carries it out on the computer, speaking back while it works.

Unlike Skydive, Glide does **not** ship its own model. It drives whatever the user already has:

- an installed, logged-in coding-agent CLI: **Claude Code**, **Codex**, **Gemini CLI**
- a **local model** (Ollama, LM Studio, llama.cpp server)
- any **API** (OpenAI-compatible endpoints such as OpenRouter/Groq/OpenAI, plus Anthropic)

Non-goals for v1: macOS, Windows, Android, on-screen annotation overlays, a live video feed to the model, multi-user use.

Future (separate specs): macOS port (new platform impl), Android app (Tauri 2 mobile, Moonshine STT locally or an API).

## 2. Decisions (from brainstorming)

| Topic | Decision |
|---|---|
| Control model | Layered: shell/app/file actions first, GUI screen control only when needed |
| STT | NVIDIA Parakeet TDT 0.6B (v2 English, int8) via sherpa-onnx, on CPU. Moonshine is reserved for mobile later |
| TTS | Edge TTS, streamed sentence by sentence while the agent is still working |
| Activation | Global hotkey (always on) + user-defined wake word(s), off by default |
| UI shell | Tauri 2 (Rust core, web UI) so it can be reused for Android |
| Autonomy | Auto-run safe actions; confirm risky ones by voice or click |
| Backend integration | Each CLI's native headless/streaming mode + Glide's own MCP server for computer tools |

Target machine: Ubuntu, GNOME on Wayland, Intel CPU (8 threads, no discrete GPU), 14 GB RAM.

## 3. Architecture

One Tauri 2 process. All logic lives in reusable Rust crates. The web UI is a thin view.

```
trigger (hotkey/wake word) → stt (VAD + Parakeet) → orchestrator → backend
                                                        │            │
                                                        │      glide-mcp (computer tools, approve)
                                                        │            │
                                                        ▼      platform layer (linux impl)
                                                  tts streamer → speaker
UI (pill / transcript / confirm / settings) subscribes to orchestrator events
```

### 3.1 Workspace layout

```
glide/
  crates/
    glide-core/       orchestrator, state machine, event bus, config, rule engine (no OS code)
    glide-voice/      audio capture (cpal), Silero VAD, Parakeet STT, keyword spotting, TTS streaming
    glide-backends/   Backend trait + claude.rs, codex.rs, gemini.rs, api_loop.rs
    glide-mcp/        MCP server (Streamable HTTP on 127.0.0.1, random port + bearer token)
    glide-platform/   Platform trait + linux/ impl (macos/ later)
  app/                Tauri 2 shell + web UI
  cli/                `glide` binary: toggle | stop | say "<text>" | status
  gnome-extension/    window list/focus/move over D-Bus
```

### 3.2 Units and their interfaces

**trigger** (`glide-voice`)
- Hotkey: registered through the `org.freedesktop.portal.GlobalShortcuts` portal. If that's unavailable, setup adds a GNOME custom keybinding that runs `glide toggle`. The CLI talks to the running app over a Unix socket at `$XDG_RUNTIME_DIR/glide.sock`.
- Stop hotkey: default `<Super>Escape`. A plain Esc Esc can't be captured globally on Wayland.
- Wake words: sherpa-onnx keyword spotting (streaming Zipformer KWS, ~3 MB). Phrases are typed as text in settings, with no training. Several phrases and a sensitivity setting are allowed. Off by default. When enabled, the mic stays open and only the KWS model runs.
- Emits `TriggerEvent::{Start, Stop}`.

**stt** (`glide-voice`)
- `cpal` captures 16 kHz mono. Silero VAD treats 400 ms of trailing silence as end of speech (configurable), with a hard cap of 30 s.
- Parakeet runs on the whole utterance through sherpa-onnx. Models load once at startup and stay in memory.
- Output: `Transcript { text, duration_ms }`.
- Also used for spoken confirmations: "yes/yeah/do it/haan" vs "no/cancel/stop/nahi".

**orchestrator** (`glide-core`)
- States: `Idle → Listening → Transcribing → Thinking/Acting → (AwaitingConfirm) → Speaking → Idle`.
- Owns the active backend session. Keeps it warm and resets after `idle_reset_min` (default 10) minutes of no use. The user can also say "new conversation".
- Barge-in: a trigger while Speaking stops TTS and starts Listening.
- Cancel (stop hotkey, "stop", ✕ in the pill): backend `cancel()`, flush TTS, platform `release_all_inputs()`.
- Publishes `UiEvent`s to the event bus: state, transcript, assistant text delta, tool activity, confirm request, error.

**backends** (`glide-backends`)
```rust
#[async_trait]
trait Backend {
    async fn ensure_ready(&mut self) -> Result<()>;            // spawn / warm
    async fn send(&mut self, user_text: &str) -> Result<EventStream>;
    async fn cancel(&mut self) -> Result<()>;
    async fn reset(&mut self) -> Result<()>;                   // new conversation
}
enum BackendEvent { TextDelta(String), ToolUse{name, summary}, ToolResult{..}, Done{usage}, Error(String) }
```
- **ClaudeCode:** one long-lived process, `claude -p --input-format stream-json --output-format stream-json --verbose --mcp-config <glide.json> --permission-prompt-tool mcp__glide__approve --append-system-prompt <glide prompt> --model <cfg>`. Each user turn is one JSON line written to stdin. Cancel sends an interrupt control message if one is supported, otherwise SIGINT, then respawns with `--resume <session_id>`.
- **Codex:** `codex app-server` (JSON-RPC over stdio). Thread per session. MCP server registered through config override. Approval requests from the server go to the rule engine and then the UI. Uses a low reasoning-effort setting by default.
- **Gemini:** no persistent headless mode, so each turn spawns `gemini -p <text> --output-format stream-json --resume <id>` with Glide's MCP server configured. The shell tool is excluded and Glide's guarded `run_shell` MCP tool is used instead, because headless Gemini has no approval hook.
- **ApiLoop:** Glide's own agent loop in Rust. Speaks OpenAI-compatible `/v1/chat/completions` (streaming, tools) and Anthropic Messages. Exposes the same MCP tool set plus `run_shell`, `read_file` and `write_file`, all guarded by the rule engine. A max-step limit (default 25) applies.
- The exact CLI flags and JSON schemas must be checked against the installed CLI versions in plan step 1. They are recorded as fixtures for the parser tests.

**glide-mcp** (`glide-mcp`)
Tools exposed to every backend:

| Tool | Purpose |
|---|---|
| `screen_text(window?)` | AT-SPI tree, flattened: role, name, bounds of visible elements. Text first, cheap |
| `screenshot(region?, max_width=1280)` | JPEG frame from the ScreenCast stream |
| `click(x,y \| element_name)`, `type(text)`, `key(combo)`, `scroll(dx,dy)` | Input |
| `do_actions([...])` | Several input actions in one call |
| `list_windows`, `focus_window(id)` | Via the GNOME extension |
| `open(target)` | App name, URL or file path (`gtk-launch` / `xdg-open`) |
| `run_shell(cmd)` | Only for Gemini and ApiLoop. Guarded |
| `approve(tool, input)` | Claude Code permission-prompt target. Returns allow/deny |
| `confirm(question)` | The agent asks the user anything it can't undo. Returns yes/no |
| `say(text)` | Short spoken status for long tasks |

The system prompt appended to every backend says: you are controlled by voice; keep spoken replies short (1–2 sentences); prefer shell/app commands; use `screen_text` before `screenshot`; batch inputs; call `confirm` before anything you can't undo.

**platform** (`glide-platform`, `linux/`)
```rust
trait Platform {
    async fn screenshot(&self, region: Option<Rect>, max_w: u32) -> Result<Jpeg>;
    async fn screen_text(&self, window: Option<WindowId>) -> Result<Vec<UiNode>>;
    async fn input(&self, actions: &[InputAction]) -> Result<()>;
    async fn release_all_inputs(&self) -> Result<()>;
    async fn windows(&self) -> Result<Vec<WindowInfo>>;
    async fn focus(&self, id: WindowId) -> Result<()>;
    async fn open(&self, target: &str) -> Result<()>;
    fn cursor_moved_by_user(&self) -> bool;   // takeover detection
}
```
Linux implementation:
- One combined **RemoteDesktop + ScreenCast** portal session (via `ashpd`) with `persist_mode=2`. The restore token is stored in `~/.local/share/glide/portal.token`, so the user approves once. PipeWire stream with cursor metadata. Frames are pulled on demand.
- Input goes through RemoteDesktop `NotifyPointerMotionAbsolute` and keyboard keysym calls on the stream. Fallback: `ydotool`, which needs a one-time udev rule set up by the setup wizard.
- AT-SPI through the `atspi` crate. Setup sets `org.gnome.desktop.interface toolkit-accessibility true`. Known limit: Chromium and Electron apps need `--force-renderer-accessibility`.
- Windows through the bundled GNOME Shell extension, which exposes D-Bus `org.glide.Windows`: List, Focus, Move.
- Takeover detection: if the cursor position in PipeWire cursor metadata differs from the last position Glide set by more than a few px, `Acting` pauses and the agent asks the user.

**tts** (`glide-voice`)
- The sentence splitter takes `TextDelta`s and emits complete sentences on `.`, `?`, `!`, newline, or after 200 chars at a comma. It skips code blocks and long paths. Code isn't spoken aloud; the pill shows it.
- Native Edge TTS websocket client in Rust (`msedge-tts` crate or an equivalent). Fallback: the configured `edge-tts` binary (`<another project's venv>`).
- Pipelined: sentence N+1 is synthesized while N plays (`rodio`). Interruptible.
- `tts = false` disables speech, and the pill still shows the text.

**rule engine** (`glide-core`)
- Input: `(tool, input)`. Output: `Allow | Ask(reason) | Deny(reason)`.
- Defaults to **Ask**: deleting (`rm`, `find -delete`, `shred`, `trash` of many files), overwriting `mv`/`cp`, `sudo`, `dd`, `mkfs`, `git push`, `git reset --hard`, `git clean`, piping to `sh`/`bash`, `kill`/`pkill`, package installs/removals, recursive `chmod`/`chown`, writes outside `$HOME`, and GUI clicks on elements named Send, Delete, Buy, Pay, Submit, Post, Confirm, Remove or Place order.
- Defaults to **Allow**: reads, searches, listing, `open`, screenshots, `screen_text`, typing, non-destructive commands.
- Shell commands are parsed into separate segments (`;`, `&&`, `|`, `$( )`), and the strictest result wins.
- Users can override rules in `~/.config/glide/rules.toml`.
- Every decision and action is appended to `~/.local/share/glide/actions.log`.

**UI** (`app/`)
- **Pill:** a small rounded window near the bottom-centre showing the state icon, live transcript, current activity ("Running: ls ~/Downloads"), a ✕ button, and Yes/No buttons when confirming. It fades 3 s after Idle. Uses the always-on-top hint where GNOME allows it.
- **Tray:** backend switcher, mute TTS, open settings, quit.
- **Settings:** backend and model, API base URL and key (stored in the keyring), hotkeys, wake words and sensitivity, TTS voice and rate, rules editor, a "run setup" button.
- **First-run wizard:** checks which CLIs are installed and logged in, downloads models, enables accessibility, requests portal access, installs the GNOME extension, sets up the optional ydotool udev rule, and runs a test phrase.

## 4. Config

`~/.config/glide/config.toml`:
```toml
[backend]
active = "claude"            # claude | codex | gemini | api
[backend.claude]
model = "sonnet"
[backend.codex]
reasoning = "low"
[backend.gemini]
model = ""                   # CLI default
[backend.api]
kind = "openai"              # openai | anthropic
base_url = "http://localhost:11434/v1"
model = "qwen3:8b"
api_key_env = "GLIDE_API_KEY" # or keyring
[voice]
stt_model = "parakeet-tdt-0.6b-v2-int8"
end_silence_ms = 400
hotkey = "<Super>space"
stop_hotkey = "<Super>Escape"
wake_words = []              # empty = off
wake_sensitivity = 0.5
tts = true
tts_voice = "en-IN-NeerjaNeural"
tts_rate = "+10%"
edge_tts_bin = ""            # fallback path, optional
[session]
idle_reset_min = 10
```
Models go in `~/.local/share/glide/models/` (~650 MB total, downloaded on first run with checksums verified).

## 5. Data flow (one command)

1. Trigger: the pill shows Listening and a chime plays. In parallel, `backend.ensure_ready()` runs.
2. VAD detects end of speech, and Parakeet transcribes (~300–700 ms). The transcript shows in the pill.
3. `backend.send(text)` returns a stream:
   - `TextDelta`: pill text + sentence splitter → TTS
   - `ToolUse`: pill activity line
   - MCP calls: rule engine, then platform. `Ask` → `AwaitingConfirm`: speak and show the question, listen for yes/no or a click, then answer the backend
4. `Done`: the pill fades and the session stays warm.

Latency target from end of speech to first action or spoken word: **under 1 s of Glide overhead**, plus model time. Typical simple commands take 1.5–3 s end to end.

## 6. Error handling

- Backend CLI not installed or not logged in: the wizard and settings show its status. At runtime, the pill shows and speaks the exact fix (for example, "Run `claude` once to log in").
- Backend process crashes: restart once with `--resume`. If it fails again, report the error and fall back to Idle.
- Edge TTS network failure: try the fallback binary, then go text-only and show a "voice offline" notice.
- Portal denied or token invalid: screen tools return a clear error to the agent, so it falls back to shell, and the pill offers "grant screen access".
- STT empty or very low confidence: the pill shows "Didn't catch that", with no backend call.
- Rule engine `Ask` with no answer within 30 s: deny.
- Cancellation always calls `release_all_inputs()`, so no key or mouse button stays held.

## 7. Testing

- **Unit:** rule-engine table tests (commands → Allow/Ask/Deny, including chained and subshell commands); sentence splitter; state machine transitions; each backend's stream parser against recorded fixtures from the real installed CLIs.
- **Fake backend** that plays back scripted events, for orchestrator and UI tests without spending tokens.
- **Integration:** `glide say "<text>"` runs the full pipeline without a mic, against each real backend (manual or opt-in, since it costs tokens).
- **Voice:** recorded WAV commands → expected transcript and end-of-speech timing within tolerance.
- **Manual checklist:** first-run portal prompt and token reuse, GNOME extension, a confirm flow by voice and by click, the stop hotkey during GUI actions, cursor takeover.

## 8. Build order (each step delivers something usable)

1. Workspace + `glide say` CLI → Claude Code backend (stream-json) → streamed Edge TTS.
2. Voice input: cpal + VAD + Parakeet + hotkey (portal / GNOME keybinding fallback).
3. Safety: glide-mcp with `approve`/`confirm`, rule engine, voice/click confirmation, stop and cancel, action log.
4. Tauri 2 app: pill, tray, settings, first-run wizard.
5. Backends: Codex app-server, Gemini, ApiLoop (OpenAI-compatible + Anthropic, which covers Ollama/LM Studio).
6. Screen control: portals, PipeWire, input, AT-SPI, GNOME extension, takeover detection.
7. User-defined wake words through sherpa-onnx KWS.

Later, as separate specs: macOS platform impl; Android (Tauri 2 mobile, Moonshine or a small local model, or an API).

## 9. Open risks

- CLI headless flags and stream schemas change often, so pin the tested versions, keep the parsers tolerant, and keep the fixtures current.
- GNOME GlobalShortcuts portal availability depends on the GNOME version; the custom-keybinding fallback covers this.
- RemoteDesktop portal behaviour differs across GNOME versions; `ydotool` is the fallback.
- AT-SPI coverage is weak in Electron and Chromium apps; screenshots are the fallback.
- Parakeet int8 CPU latency on this specific CPU needs measuring in step 2; Moonshine base is the emergency fallback.
