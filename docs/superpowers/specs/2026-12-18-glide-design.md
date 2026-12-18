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

All logic lives in a headless **runtime** (`glide-core::Runtime`) that wires together trigger, STT, orchestrator, backends, MCP server and TTS. It can be hosted two ways:

- **`glide daemon`** (from `cli/`): runs the runtime with no GUI and listens on `$XDG_RUNTIME_DIR/glide.sock`. This is the host for build steps 1–3, and remains useful for debugging.
- **Tauri 2 app** (from step 4): embeds the same `Runtime` in-process and adds the UI. It also listens on `glide.sock`, so the `glide` CLI works with either host. Only one host runs at a time (lock file).

The web UI is a thin view over runtime events.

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
  cli/                `glide` binary: daemon | toggle | stop | say "<text>" | status
  gnome-extension/    window List/Focus + PlacePill over D-Bus (arrives in step 6)
```

### 3.2 Units and their interfaces

**trigger** (`glide-voice`)
- Hotkey: registered through the `org.freedesktop.portal.GlobalShortcuts` portal. If that's unavailable, setup adds a GNOME custom keybinding that runs `glide toggle`. The CLI talks to the running host (daemon or app) over a Unix socket at `$XDG_RUNTIME_DIR/glide.sock`.
- Stop hotkey: default `<Super>Escape`. A plain Esc Esc can't be captured globally on Wayland.
- Wake words: each stretch of speech is transcribed locally with Parakeet and its opening compared by sound with the phrases (see the build notes). Phrases are plain text, no training. Several phrases and a sensitivity setting are allowed. Off by default; when on, the mic stays open and speech not meant for Glide is dropped.
- Emits `TriggerEvent::{Start, Stop}`.

**stt** (`glide-voice`)
- `cpal` captures 16 kHz mono. Silero VAD treats 400 ms of trailing silence as end of speech (configurable), with a hard cap of 30 s.
- Parakeet runs on the whole utterance through sherpa-onnx. Models load once at startup and stay in memory.
- Output: `Transcript { text, duration_ms }`.
- Also used for spoken confirmations. Parakeet v2 is English-only, so v1 matches English phrases: yes / yeah / yep / do it / go ahead / confirm vs no / nope / cancel / stop / don't. Anything else re-asks once, then denies. Hindi words ("haan", "nahi") are a v2 item via Parakeet v3 (multilingual).
- "Didn't catch that" heuristic (sherpa transducers give no reliable confidence score): VAD speech duration < 300 ms, or a transcript with fewer than 2 letters after trimming.

**orchestrator** (`glide-core`)
- States: `Idle → Listening → Transcribing → Thinking/Acting → (AwaitingConfirm) → Speaking → Idle`.
- Owns the active backend session. Keeps it warm and resets after `idle_reset_min` (default 10) minutes of no use. The user can also say "new conversation".
- Speaking overlaps with Thinking/Acting (TTS plays while the agent works). A `speaking` flag is tracked alongside the main state, not as a separate step.
- Trigger while busy (Thinking, Acting or speaking): stop TTS immediately and start Listening; the agent keeps working. If the utterance is a stop phrase ("stop", "cancel"; Hindi phrases like "ruko" wait for v2), cancel the turn. Otherwise queue it as a follow-up message, sent once the current turn finishes (Claude stream-json accepts queued input; other backends receive it as the next turn).
- Trigger while AwaitingConfirm: the utterance is treated as the yes/no answer.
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
- **ApiLoop:** Glide's own agent loop in Rust. Speaks OpenAI-compatible `/v1/chat/completions` (streaming, tools) and Anthropic Messages. Calls the glide-mcp tool handlers directly in-process (same tool set, including `run_shell`, `read_file`, `write_file`, `edit_file`), all guarded by the rule engine. A max-step limit (default 25) applies.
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
| `run_shell(cmd)`, `read_file`, `write_file`, `edit_file` | Only for Gemini and ApiLoop. Guarded |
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
- Windows through the bundled GNOME Shell extension, which exposes D-Bus `org.glide.Windows`: List, Focus, and PlacePill. PlacePill keeps Glide's pill window above other windows at bottom-centre, since Wayland doesn't let apps do this themselves.
- The PipeWire stream is opened lazily on the first screen tool call and **kept running for the rest of the turn**; it closes when the orchestrator returns to Idle. Screenshots take the latest frame.
- Takeover detection (while the stream is running): if the cursor position in PipeWire cursor metadata differs from the last position Glide set by more than 8 px, `Acting` pauses and the agent asks the user.

**tts** (`glide-voice`)
- The sentence splitter takes `TextDelta`s and emits complete sentences on `.`, `?`, `!`, newline, or after 200 chars at a comma. It skips code blocks and long paths. Code isn't spoken aloud; the pill shows it.
- A **persistent Edge TTS worker**: one long-lived Python process using the `edge_tts` library, started once and kept warm. It reads sentences as JSON lines on stdin and writes framed MP3 bytes on stdout. Why not a native Rust client: edge-tts 7.x computes a `Sec-MS-GEC` token with a custom algorithm Microsoft changes from time to time; the upstream library tracks it, a Rust port would break silently. Glide creates its own venv with `uv` at `~/.local/share/glide/tts-venv` (`glide setup`), and never depends on other projects' venvs (the reel-builder venv on this machine turned out to be broken). `tts_python` in config overrides the interpreter.
- Pipelined: sentence N+1 is synthesized while N plays (`rodio`). Interruptible.
- `tts = false` disables speech, and the pill still shows the text.

**Where approval happens (one rule, every backend)**
1. **Glide MCP tools** (`mcp__glide__*`) are **pre-allowed in every CLI**, so the CLI never prompts for them. The rule engine runs **inside glide-mcp** on every call, so each action is checked exactly once.
2. **A CLI's own native tools** are checked by the rule engine through that CLI's approval hook:
   - Claude Code: `--allowedTools "mcp__glide__*,Read,Glob,Grep,WebSearch,WebFetch"`. Every other native tool (Bash, Write, Edit, …) goes to `--permission-prompt-tool mcp__glide__approve`, which runs the rule engine.
   - Codex: app-server approval requests (exec and patch) are sent to the rule engine.
   - Gemini (no headless approval hook): native shell, write-file and edit tools are **excluded** through Gemini's tool-exclusion settings. Read, search, glob and web tools are allowed. Glide's MCP server is marked trusted, and Gemini uses Glide's guarded `run_shell`, `write_file` and `edit_file` tools instead.
   - ApiLoop: it only has Glide tools, so rule 1 covers it.
3. **Before step 3 exists** (build steps 1–2), Claude Code runs with only the read-only allow list above and **no** permission-prompt tool. Any other tool call is denied by the CLI, and the agent says it can't do that yet.

**rule engine** (`glide-core`)
- Input: `(tool, input)`. Output: `Allow | Ask(reason) | Deny(reason)`.
- Defaults to **Ask**: deleting (`rm`, `find -delete`, `shred`, `trash` of many files), overwriting `mv`/`cp`, `sudo`, `dd`, `mkfs`, `git push`, `git reset --hard`, `git clean`, piping to `sh`/`bash`, `kill`/`pkill`, package installs/removals, recursive `chmod`/`chown`, writes outside `$HOME`, and GUI clicks on elements named Send, Delete, Buy, Pay, Submit, Post, Confirm, Remove or Place order.
- Defaults to **Allow**: reads, searches, listing, `open`, screenshots, `screen_text`, typing, non-destructive commands.
- Shell commands are parsed into separate segments (`;`, `&&`, `|`, `$( )`), and the strictest result wins.
- Users can override rules in `~/.config/glide/rules.toml`.
- Every decision and action is appended to `~/.local/share/glide/actions.log`.

**UI** (`app/`)
- **Pill:** a small rounded window near the bottom-centre showing the state icon, live transcript, current activity ("Running: ls ~/Downloads"), a ✕ button, and Yes/No buttons when confirming. It fades 3 s after Idle. The GNOME extension handles positioning and keeping it on top. Without the extension, it's a normal window wherever GNOME places it.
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
end_silence_ms = 700        # 400–600 cut natural mid-sentence pauses in testing
hotkey = "<Super>g"            # <Super>space is GNOME's input-source switch
stop_hotkey = "<Shift><Super>g"  # <Super>Escape is mutter's restore-shortcuts
wake_words = []              # empty = off
wake_sensitivity = 0.5
barge_in = true             # listen while Glide thinks or speaks
tts = true
tts_voice = "en-IN-NeerjaNeural"
tts_rate = "+10%"
tts_python = ""             # optional: python with edge_tts installed; default = glide-managed venv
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
- Edge TTS network failure: restart the worker once, then go text-only and show a "voice offline" notice.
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

1. Workspace + `glide-core::Runtime` + `glide daemon` / `glide say` → Claude Code backend (stream-json, read-only allow list) → streamed Edge TTS. Output appears in the terminal.
2. Voice input: cpal + VAD + Parakeet + hotkey (portal / GNOME keybinding fallback running `glide toggle`).
3. Safety: glide-mcp with `approve`/`confirm`, rule engine, **voice-only** confirmation (the prompt is also printed in the daemon log), stop and cancel, action log. Claude Code gets its full tool set from here on.
4. Tauri 2 app embedding the Runtime: pill (adds click confirmation), tray, settings, first-run wizard. Until step 6 the pill is a normal window (no fixed position or on-top).
5. Backends: Codex app-server, Gemini, ApiLoop (OpenAI-compatible + Anthropic, which covers Ollama/LM Studio).
6. Screen control: portals, PipeWire, input, AT-SPI, GNOME extension, takeover detection.
7. User-defined wake words.
8. **Immersive mode** (own spec before building): full-screen mirrored webcam view with a futuristic overlay; local MediaPipe hand tracking; gestures (pinch = grab, spread = open/expand, palm = release, swipe = dismiss) to grab app icons and open them, and to move/resize real windows through the step-6 GNOME extension. Voice works alongside.

Later, as separate specs: macOS platform impl; Android (Tauri 2 mobile, Moonshine or a small local model, or an API).

## 9. Open risks

- CLI headless flags and stream schemas change often, so pin the tested versions, keep the parsers tolerant, and keep the fixtures current.
- GNOME GlobalShortcuts portal availability depends on the GNOME version; the custom-keybinding fallback covers this.
- RemoteDesktop portal behaviour differs across GNOME versions; `ydotool` is the fallback.
- AT-SPI coverage is weak in Electron and Chromium apps; screenshots are the fallback.
- Parakeet int8 CPU latency on this specific CPU needs measuring in step 2; Moonshine base is the emergency fallback.
- GNOME Wayland doesn't let apps set always-on-top or their own window position, so the pill depends on the GNOME extension for both.

## 10. Planning note

This spec covers 7 build steps. Write **one implementation plan per step** (step 1 first), each ending in a working, testable result.

## 11. Build notes (decisions made while implementing)

- **Hotkeys:** defaults are `<Super>g` (talk) and `<Shift><Super>g` (stop), because `<Super>space` and `<Super>Escape` are taken by GNOME on this machine. Installed as GNOME custom shortcuts by `glide hotkeys`; the GlobalShortcuts portal is deferred.
- **End of speech:** 700 ms of silence (measured: 400–600 ms split sentences at natural pauses; 700 ms ends ~0.47 s after the last word).
- **Claude Code:** `--bare` can't use subscription login; `--setting-sources project --strict-mcp-config` is used instead. Read-only commands such as `ls` and `find` run in step 1–2 mode because Claude Code treats them as safe.
- **TTS:** persistent Python `edge_tts` worker in a Glide-managed `uv` venv (see §3.2 tts).
- **Testing without a mic:** `glide listen --wav file.wav` runs a recording through the same VAD → STT → agent path.
- **Measured on this laptop (i5 CometLake, CPU only):** Parakeet transcribes 7.4 s of audio in 1.1 s (a short command in ~0.27 s); model load 3.4 s once at startup; warm Claude follow-up turn TTFT ≈ 0.9 s; stop silences speech in ~0.1 s.

### Build notes — steps 5 & 7 (2026-12-18)

- **Codex** runs as `codex app-server` (one warm process, one thread). Approval requests (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, MCP elicitation) go to the same rule engine and log as Claude's approve tool (`glide_mcp::decide`). Commentary text is shown as activity and not spoken; only `final_answer` text is spoken. A live turn takes ~5 s; context carries across turns.
- **API / local models** (`backend.active = "api"`): Glide's own loop speaks OpenAI-compatible SSE (Ollama, LM Studio, llama.cpp, OpenRouter, Groq, OpenAI) or Anthropic Messages. Tools: `run_shell`, `read_file`, `write_file`, all checked by the rules. Shell output goes to a temp file, not a pipe, so `setsid -f` GUI apps can't hang the turn. A cancelled or failed turn is rolled back out of the history. `glide use api --url … --model … --key-env …` switches.
- **Gemini CLI** is deferred: it is not installed here, so there's nothing to test against.
- **Wake words** first used sherpa-onnx KWS, replaced below: on a real microphone it missed most attempts. Caveat: an always-open mic switches Bluetooth headsets to the call profile.

### Build notes: notch UI and screen control (2026-12-18)

- **Why the notch is a GNOME Shell extension:** on GNOME Wayland an app window can't place itself at the top centre, and GNOME has no layer-shell. The extension draws the notch natively under the top bar and connects to the daemon socket with `{"cmd":"watch","hands":true}`. It gets every `UiEvent`, including `level` (mic loudness, 20 a second), `speaking` and `voice`. Left click talks, right click stops, the Yes/No buttons answer questions, and the 🔊 chip cycles the voice.
- **Screen control without portals:** the same extension is Glide's eyes and hands. Screenshots use `Shell.Screenshot.screenshot_area` on one monitor, with the notch hidden. Pointer and keyboard use mutter's virtual input devices (`Clutter…create_virtual_device`). Windows come from `display.get_tab_list`, and apps open with `Shell.AppSystem` (`app.activate()`). The daemon sends `{"type":"rpc"}` lines down the watch connection, and the extension answers with `{"cmd":"rpc_result"}`. This was chosen over the ScreenCast/RemoteDesktop portals: there are no permission dialogs, no PipeWire dependency, and window and app knowledge comes for free. The downside is that it only works on GNOME.
- **MCP tools:** `screenshot` (JPEG, longest side 1366, coordinates mapped back through the monitor's logical size), `click` (with a required `target`, checked against the dangerous-click words), `type_text` (checked as a shell command when a terminal is focused; non-ASCII text is pasted), `press_keys`, `scroll`, `list_windows`, `focus_window` and `open_app`. The last screenshot's mapping is shared across MCP sessions.
- **Clicks hover first:** a click moves the pointer onto the target and waits ~120 ms before pressing. The first test click on a GTK header button didn't open its menu; with the hover delay, the menu opened and all four Calculator clicks landed, the first one starting from across the screen.
- **Verified in a headless nested GNOME Shell 50:** run `gnome-shell --headless --virtual-monitor`, with XDG_CONFIG_HOME and XDG_DATA_HOME isolated for the whole `dbus-run-session`. Otherwise dconf writes leak into the real session. Results: the agent did "12 × 34 in Calculator by clicking" in 14 s and answered 408. Typing `rm …` into Terminal asked first, and the answer "no" kept the file.

### Reading the screen (AT-SPI)

- `read_screen` finds the focused window (the extension reports its pid and title), walks its accessibility tree with the pure-Rust `atspi` crate, and returns a compact outline: buttons, links, fields and similar get `[n]` numbers, and other text is listed plain. It skips hidden nodes and stops at 300 lines or 4000 nodes. Calculator takes about 90 ms.
- Numbers stay stable for a window across reads, so `[29] "="` still means `=` after the display changes.
- `press_element` uses the element's own action (click/press/activate/…), falling back to a click on its on-screen position. It goes through the same safety check as `click`, by element name.
- Screen actions run one at a time in arrival order. Agents sometimes send several presses at once, which otherwise landed out of order.
- GTK 4 doesn't report sensitive/enabled state reliably, so the outline doesn't claim "disabled".

### Immersive mode

- A local page (`immersive/`, compiled into the binary) served by the daemon on 127.0.0.1 with a random token, opened in a Chrome/Chromium kiosk window with its own profile. Only that profile auto-grants the camera.
- MediaPipe HandLandmarker (tasks-vision 1.4.0, float16 model) runs in the page on GPU, falling back to CPU. The assets (~23 MB) are downloaded once into `~/.local/share/glide/immersive/`.
- Gestures (`immersive/gestures.mjs`, unit-tested in Node): pinch with hysteresis (on below 0.30 palm lengths, off above 0.45) grabs the orb under the pinch point. The orb follows the hand and grows as the fingers open, and opens once fully spread for 160 ms. If the hand goes limp for 1.6 s or is lost for 0.7 s, the orb is dropped back. Both open palms held for 1.2 s exit.
- Opening: apps go through the extension's `open_app` (falling back to `gtk-launch`), sites through `xdg-open`. Then the kiosk window closes.
- Testing: `?sim` exposes `window.glideSim(hands)` for injecting landmarks. The end-to-end test drives a fake camera over DevTools in a hidden nested GNOME Shell: pinch the Files orb, drag it, spread, and Files opens.

### Hand control on the desktop

- Opening an app from the launcher no longer ends immersive mode. The kiosk window is minimized (desktop mode) and keeps tracking. Frames are read straight from the camera track (`MediaStreamTrackProcessor`), not `requestAnimationFrame`, and Chrome runs with background throttling off, so tracking keeps its full rate while hidden.
- The page streams hands (cursor, pinch edges, open palm, fingertips; normalized to the screen) over a WebSocket to the daemon. The daemon forwards them to the extension only in desktop mode. In desktop mode the middle of the camera view (x 0.12–0.88, y 0.10–0.80) covers the whole screen, so the edges are reachable.
- The extension draws a click-through Cairo overlay above everything: fingertips, a pinch ring, a glow on the hovered or held window, and drop zones. It runs the logic in `desk.js` (pure, tested with `node desk.test.mjs`):
  - pinch a window to move it;
  - a second hand pinching while holding resizes the window uniformly by the change in hand distance, centred on the hands' midpoint (min 360×240, max the screen);
  - releasing over Minimize / Close / Maximize does that;
  - both palms held for 1 s bring the launcher back.
- Modes: `glide immersive` shows the launcher (starting it if needed). `--toggle` (the hotkey) goes off → launcher, desktop → launcher, launcher → off. `--off` turns it off. Turning off hides the window at once, then sends SIGTERM to Chrome's process group and SIGKILL after 2 s.
- Without the extension, desktop mode is impossible, so opening an app ends immersive mode with a notice.
- The agent's `window` tool (close, minimize, maximize, restore, focus, move, resize, by app, title or id) shares the extension's window actions. It handles Mutter 18's argument-less `maximize()`/`unmaximize()` as well as the older flags API.

### Talking over Glide, and the wake word

- **Echo:** a private `pipewire -c` helper runs `echo-cancel` (WebRTC, monitor mode), so default devices are untouched. It needs about 3 s of Glide's speech to adapt. While both talk, it leaves only 0.2–0.4 s scraps of the user.
- **So Glide pauses first and decides after** (`barge.rs`). A scrap above a loudness floor pauses speech; the microphone is then clean. Glide's leftovers end at the pause and a person talks on, so only speech that outlasts the pause by 0.35 s counts as a request. Shorter sounds can only be a "stop". One- or two-word phrases are ignored while busy unless said by name ("Hey Glide, louder"). Otherwise Glide carries on where it paused.
- **Context** (`convo.rs`): the next prompt carries a note with the interrupted request, the steps already started and what the user had heard. This works the same for every backend.
- Spoken interruptions never answer a yes/no question, and typed requests never open the microphone.
- **Wake word:** matched on Parakeet's text with sound-alike spellings ("Hey Glyde", "Eight line"). Short phrases are retried with a second of other speech appended, which the model transcribes better. Recordings keep 0.4 s of lead-in so soft first sounds are not clipped.
- **Known limits:** with loud speakers a single "stop" is sometimes missed and Glide may pause briefly for its own voice. Headphones avoid both.
- `GLIDE_MIC_NODE` and `GLIDE_SPEAKER_NODE` point Glide at virtual devices for tests; `cargo run -p glide-voice --example probe` shows what the microphone triggers.
