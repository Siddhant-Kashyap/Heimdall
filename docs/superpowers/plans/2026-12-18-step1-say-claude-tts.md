# Step 1: `glide say` → Claude Code → streamed Edge TTS — Implementation Plan

> **For agentic workers:** REQUIRED: Use superpowers:subagent-driven-development (if subagents available) or superpowers:executing-plans to implement this plan. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Type `glide say "what's in my Downloads folder?"` and hear Claude Code's answer spoken sentence by sentence while it is still being generated. The `glide daemon` keeps the Claude process warm between commands.

**Architecture:** A Cargo workspace. `glide-backends` drives a long-lived `claude -p` process over stream-json and turns its output into `BackendEvent`s. `glide-voice` splits streamed text into speakable sentences and sends them to a persistent Python `edge_tts` worker (Glide-managed venv); MP3 frames come back and play in order through rodio. `glide-core::Runtime` runs one turn at a time from a queue, wires events → TTS → `UiEvent` broadcast, and supports stop. The `glide` CLI hosts the Runtime as a daemon on a Unix socket, or in-process for a one-shot `say`.

**Tech Stack:** Rust 1.100 (edition 2021), tokio, serde/serde_json, toml, async-trait, tokio-util (CancellationToken), rodio 0.20 (symphonia-mp3), clap 4, dirs, tracing. Python 3 + `edge-tts` in a `uv` venv.

**Spec:** `docs/superpowers/specs/2026-12-18-glide-design.md` §3.2 (backends: ClaudeCode, tts, orchestrator), §3.2 "Where approval happens" rule 3 (read-only mode before step 3), §8 step 1.

**Verified facts (claude 2.1.352, recorded 2026-12-18):**
- `--bare` reports "Not logged in" with subscription auth, so it can't be used. Use `--setting-sources project --strict-mcp-config` to skip user plugins/MCP while keeping login.
- Process stays alive across turns: write one `{"type":"user","message":{"role":"user","content":"…"}}` line per turn; each turn ends with a `{"type":"result",…}` line. Second-turn TTFT ≈ 0.87 s.
- With `--include-partial-messages`, text arrives as `stream_event` → `event.type == "content_block_delta"` with `delta.type == "text_delta"`. Complete tool calls arrive as `type:"assistant"` messages with `content[].type == "tool_use"` (`name`, `input`). Results arrive as `type:"user"` messages with `content[].type == "tool_result"` (optional `is_error`). Lines with a non-null `parent_tool_use_id` come from subagents: ignore their text.
- `--permission-prompts none` denies anything not in `--allowedTools` automatically.
- Fixtures: `crates/glide-backends/tests/fixtures/claude_text_turn.jsonl` (one turn, text "Hello there. How are you?") and `claude_tool_two_turns.jsonl` (turn 1: Read note.txt → "pineapple"; turn 2: text only).

---

## File map

```
Cargo.toml                                   workspace
crates/glide-backends/
  Cargo.toml
  src/lib.rs            Backend trait, re-exports
  src/event.rs          BackendEvent
  src/claude_parse.rs   ClaudeParser: one stream-json line → Vec<BackendEvent>  (pure)
  src/claude.rs         ClaudeCode: process lifecycle, send, interrupt, resume
  tests/claude_parse.rs fixture tests
crates/glide-voice/
  Cargo.toml
  src/lib.rs
  src/splitter.rs       SentenceSplitter + clean_for_speech  (pure)
  src/tts.rs            Tts actor: worker process, ordered player, stop, idle watch
  src/tts_worker.py     embedded Python worker
crates/glide-core/
  Cargo.toml
  src/lib.rs
  src/config.rs         Config + defaults + load
  src/paths.rs          config/data/runtime dirs
  src/prompt.rs         voice system prompt
  src/runtime.rs        Runtime: turn queue, events, stop
cli/
  Cargo.toml
  src/main.rs           clap: daemon | say | stop | status | setup
  src/ipc.rs            socket protocol (Request / Envelope JSON lines)
  src/print.rs          terminal rendering of events
```

---

### Task 1: Workspace skeleton

**Files:** Create `Cargo.toml`, `.gitignore`, the four crate `Cargo.toml`s and empty `src/lib.rs` / `cli/src/main.rs`.

- [ ] **Step 1: Write the workspace files**

`Cargo.toml`:
```toml
[workspace]
resolver = "2"
members = ["crates/glide-backends", "crates/glide-voice", "crates/glide-core", "cli"]

[workspace.package]
version = "0.1.0"
edition = "2021"
license = "MIT"

[workspace.dependencies]
tokio = { version = "1", features = ["full"] }
tokio-util = "0.7"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
anyhow = "1"
async-trait = "0.1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
toml = "0.8"
dirs = "6"
clap = { version = "4", features = ["derive"] }
rodio = { version = "0.20", default-features = false, features = ["symphonia-mp3"] }
glide-backends = { path = "crates/glide-backends" }
glide-voice = { path = "crates/glide-voice" }
glide-core = { path = "crates/glide-core" }
```
`.gitignore`: `target/`

Each crate `Cargo.toml` uses `version.workspace = true`, `edition.workspace = true` and `{ workspace = true }` dependencies:
- glide-backends: tokio, tokio-util, serde, serde_json, anyhow, async-trait, tracing
- glide-voice: tokio, serde, serde_json, anyhow, tracing, rodio
- glide-core: glide-backends, glide-voice, tokio, tokio-util, serde, serde_json, anyhow, tracing, toml, dirs
- cli (package `glide-cli`, `[[bin]] name = "glide"`): glide-core, glide-backends, tokio, serde, serde_json, anyhow, clap, tracing, tracing-subscriber

- [ ] **Step 2: Build**

Run: `cargo build`
Expected: compiles (rodio needs `libasound2-dev`; if missing, stop and ask the user to install the apt packages).

- [ ] **Step 3: Commit** `chore: cargo workspace skeleton`

---

### Task 2: BackendEvent + ClaudeParser (TDD with fixtures)

**Files:** `crates/glide-backends/src/{lib.rs,event.rs,claude_parse.rs}`, `crates/glide-backends/tests/claude_parse.rs`

`event.rs`:
```rust
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendEvent {
    TextDelta { text: String },
    ToolUse { name: String, summary: String },
    ToolResult { is_error: bool },
    Done { session_id: Option<String>, cost_usd: Option<f64>, duration_ms: Option<u64> },
    Cancelled,
    Error { message: String },
}
```

`ClaudeParser` API: `ClaudeParser::default()`, `parse_line(&mut self, line: &str) -> Vec<BackendEvent>`, `session_id(&self) -> Option<&str>`.
Rules:
- Invalid JSON or blank → `vec![]`.
- Any line with `session_id` → remember it.
- `parent_tool_use_id` non-null → `vec![]`.
- `stream_event` with `content_block_delta`/`text_delta` → `TextDelta`.
- `assistant` → one `ToolUse` per `tool_use` block, `summary = summarize_tool(name, input)`.
- `user` → one `ToolResult` per `tool_result` block (`is_error` defaults to false).
- `result` → if `is_error == true` or `subtype` starts with `"error"` → `Error{message: result-or-subtype}`, else `Done{session_id, cost_usd: total_cost_usd, duration_ms}`.

`summarize_tool(name, input)`: Bash → `command`; Read/Write/Edit/NotebookEdit → `file_path`; Glob/Grep → `pattern`; WebFetch → `url`; WebSearch → `query`; otherwise compact JSON of `input` truncated to 80 chars. Long values are truncated to 80 chars with `…`.

- [ ] **Step 1: Write failing tests** `tests/claude_parse.rs`:
```rust
use glide_backends::{BackendEvent, ClaudeParser};

fn run(fixture: &str) -> Vec<BackendEvent> {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let mut p = ClaudeParser::default();
    std::fs::read_to_string(path).unwrap().lines().flat_map(|l| p.parse_line(l)).collect()
}
fn text(evs: &[BackendEvent]) -> String {
    evs.iter().filter_map(|e| match e { BackendEvent::TextDelta { text } => Some(text.as_str()), _ => None }).collect()
}

#[test]
fn text_turn_streams_text_then_done() {
    let evs = run("claude_text_turn.jsonl");
    assert_eq!(text(&evs), "Hello there. How are you?");
    assert!(matches!(evs.last(), Some(BackendEvent::Done { session_id: Some(_), .. })));
}

#[test]
fn tool_turns_emit_tool_use_result_and_two_dones() {
    let evs = run("claude_tool_two_turns.jsonl");
    let tool = evs.iter().find_map(|e| match e { BackendEvent::ToolUse { name, summary } => Some((name.clone(), summary.clone())), _ => None }).unwrap();
    assert_eq!(tool.0, "Read");
    assert!(tool.1.ends_with("note.txt"));
    assert!(evs.contains(&BackendEvent::ToolResult { is_error: false }));
    assert_eq!(evs.iter().filter(|e| matches!(e, BackendEvent::Done { .. })).count(), 2);
    assert!(text(&evs).contains("pineapple"));
}

#[test]
fn error_result_and_garbage() {
    let mut p = ClaudeParser::default();
    assert!(p.parse_line("not json").is_empty());
    let evs = p.parse_line(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s1"}"#);
    assert!(matches!(&evs[0], BackendEvent::Error { .. }));
    assert_eq!(p.session_id(), Some("s1"));
}

#[test]
fn subagent_text_is_ignored() {
    let mut p = ClaudeParser::default();
    let l = r#"{"type":"stream_event","parent_tool_use_id":"toolu_x","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hidden"}}}"#;
    assert!(p.parse_line(l).is_empty());
}
```
- [ ] **Step 2:** `cargo test -p glide-backends` → FAIL (does not compile).
- [ ] **Step 3:** Implement `event.rs` and `claude_parse.rs`; `lib.rs` declares `pub mod event; mod claude_parse; pub use event::BackendEvent; pub use claude_parse::{ClaudeParser, summarize_tool};`.
- [ ] **Step 4:** `cargo test -p glide-backends` → PASS (4 tests).
- [ ] **Step 5: Commit** `feat(backends): Claude stream-json parser with recorded fixtures`

---

### Task 3: Backend trait + ClaudeCode process driver

**Files:** `crates/glide-backends/src/{lib.rs,claude.rs}`

```rust
#[async_trait::async_trait]
pub trait Backend: Send {
    fn name(&self) -> &'static str;
    async fn ensure_ready(&mut self) -> anyhow::Result<()>;
    /// Runs one turn. Emits events on `tx`, ending with exactly one of Done / Error / Cancelled.
    async fn send(&mut self, text: &str, tx: tokio::sync::mpsc::UnboundedSender<BackendEvent>,
                  cancel: tokio_util::sync::CancellationToken) -> anyhow::Result<()>;
    async fn reset(&mut self) -> anyhow::Result<()>;
}
```

`ClaudeConfig { bin: String, model: String, effort: Option<String>, allowed_tools: Vec<String>, append_system_prompt: String, cwd: PathBuf, extra_args: Vec<String> }`.

`ClaudeCode::build_args(&self, resume: Option<&str>) -> Vec<String>` returns, in order:
`-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --setting-sources project --strict-mcp-config --add-dir <cwd> --model <model> [--effort <e>] --allowedTools <comma-joined> --permission-prompts none --append-system-prompt <prompt> [--resume <id>] <extra_args…>`

Behaviour:
- `ensure_ready`: if no child, or `try_wait()` shows it exited, spawn `bin` with `build_args(self.session_id)` in `cwd`, `kill_on_drop(true)`, stdin/stdout piped. stderr is piped to a task that logs each line at `debug`.
- `send`: `ensure_ready`; write the user JSON line + `\n`; flush; then `select!` on `cancel.cancelled()` and `lines.next_line()`. Each parsed event goes to `tx`; return after `Done`/`Error`. On `Done`, store `session_id`. EOF → drop child, send `Error{"Claude Code exited unexpectedly"}`.
- Cancel: write `{"type":"control_request","request_id":"glide-<n>","request":{"subtype":"interrupt"}}`, then read lines until a `result` line or 2 s pass. On timeout, kill the child (respawned with `--resume` on the next turn). Send `Cancelled`.
- `reset`: kill the child, clear `session_id`.

- [ ] **Step 1: Write a failing unit test** in `claude.rs` (`#[cfg(test)]`): build a config with `model "sonnet"`, tools `["Read","Glob"]`, prompt `"P"`, cwd `/home/x`; assert `build_args(Some("abc"))` contains, as adjacent pairs, `--model sonnet`, `--allowedTools Read,Glob`, `--permission-prompts none`, `--resume abc`, `--setting-sources project`, and that `build_args(None)` has no `--resume`.
- [ ] **Step 2:** `cargo test -p glide-backends` → FAIL.
- [ ] **Step 3:** Implement `claude.rs` and the trait in `lib.rs`.
- [ ] **Step 4:** `cargo test -p glide-backends` → PASS.
- [ ] **Step 5: Live test (ignored by default):** `#[tokio::test] #[ignore] async fn live_two_turns()`. It runs two turns with model `haiku`: "Say exactly: one." then "Say exactly: two.". Assert both turns end with `Done` and the texts contain "one" / "two". Run: `cargo test -p glide-backends -- --ignored live_two_turns`. Expected PASS (costs < $0.01).
- [ ] **Step 6: Commit** `feat(backends): warm Claude Code process driver with interrupt and resume`

---

### Task 4: SentenceSplitter + clean_for_speech (TDD)

**Files:** `crates/glide-voice/src/{lib.rs,splitter.rs}`

API: `SentenceSplitter::default()`, `push(&mut self, delta: &str) -> Vec<String>`, `flush(&mut self) -> Option<String>`; `pub fn clean_for_speech(s: &str) -> Option<String>`.

Rules:
- Text inside ``` fences is dropped (fence state carries across deltas).
- A sentence ends at `.`, `!` or `?` followed by whitespace, or at `\n`. If the buffer reaches 200 chars with no boundary, cut after the last `", "`, or failing that, at 200.
- `clean_for_speech`: remove `` ` ``, `*`, `_` used as emphasis, and leading `#`, `-`, `>`, `•`, `1.` list markers. Replace any whitespace-delimited token that contains `/` and is longer than 25 chars with its last non-empty path component. Collapse whitespace. Return `None` if no letters or digits remain.

- [ ] **Step 1: Failing tests** in `splitter.rs`:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    fn all(deltas: &[&str]) -> Vec<String> {
        let mut s = SentenceSplitter::default();
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.flush());
        out
    }
    #[test] fn splits_across_deltas() {
        assert_eq!(all(&["Hello there. How", " are you?", " Fine"]), vec!["Hello there.", "How are you?", "Fine"]);
    }
    #[test] fn no_split_inside_numbers_or_filenames() {
        assert_eq!(all(&["Version 3.5 is in note.txt now."]), vec!["Version 3.5 is in note.txt now."]);
    }
    #[test] fn drops_code_blocks() {
        assert_eq!(all(&["Run this:\n```\nls -la\n", "```\nDone."]), vec!["Run this:", "Done."]);
    }
    #[test] fn newline_is_boundary_and_markdown_cleaned() {
        assert_eq!(all(&["## Files\n- **a.txt**\n- `b.txt`\n"]), vec!["Files", "a.txt", "b.txt"]);
    }
    #[test] fn long_paths_shortened() {
        assert_eq!(clean_for_speech("Saved in /tmp/claude-1000/s/1787/scratchpad/fx/ ok").unwrap(), "Saved in fx ok");
    }
    #[test] fn long_run_on_cut_at_comma() {
        let s = format!("{}, and more words here", "word ".repeat(45));
        let out = all(&[&s]);
        assert!(out.len() >= 2 && out[0].len() <= 200);
    }
    #[test] fn symbols_only_dropped() { assert_eq!(clean_for_speech("---"), None); }
}
```
- [ ] **Step 2:** `cargo test -p glide-voice splitter` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test -p glide-voice splitter` → PASS (7 tests).
- [ ] **Step 5: Commit** `feat(voice): streaming sentence splitter for speech`

---

### Task 5: Persistent Edge TTS worker + ordered player

**Files:** `crates/glide-voice/src/{tts.rs,tts_worker.py}`

`tts_worker.py`, embedded with `include_str!` and written to `<data_dir>/tts_worker.py` on start. It reads JSON lines `{"id":N,"text":…,"voice":…,"rate":…}` and runs each request as its own asyncio task, so syntheses overlap. On success it writes `AUDIO <id> <len>\n` followed by `len` MP3 bytes; on failure, `ERR <id> <message>\n`. stdout writes are serialized with an asyncio.Lock.

```python
import sys, json, asyncio
import edge_tts

out = sys.stdout.buffer
lock = asyncio.Lock()

async def synth(req):
    rid = int(req.get("id", 0))
    try:
        buf = bytearray()
        com = edge_tts.Communicate(req["text"], req["voice"], rate=req.get("rate", "+0%"))
        async for c in com.stream():
            if c["type"] == "audio":
                buf += c["data"]
        async with lock:
            out.write(f"AUDIO {rid} {len(buf)}\n".encode()); out.write(buf); out.flush()
    except Exception as e:
        msg = str(e).replace("\n", " ")[:200]
        async with lock:
            out.write(f"ERR {rid} {msg}\n".encode()); out.flush()

async def main():
    loop = asyncio.get_running_loop()
    reader = asyncio.StreamReader()
    await loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    out.write(b"READY\n"); out.flush()
    while True:
        line = await reader.readline()
        if not line:
            break
        try:
            req = json.loads(line)
        except ValueError:
            continue
        asyncio.create_task(synth(req))

asyncio.run(main())
```

Rust `Tts`:
```rust
pub struct TtsConfig { pub python: PathBuf, pub worker_path: PathBuf, pub voice: String, pub rate: String, pub enabled: bool }
pub struct Tts { /* cmd sender, next_id: Arc<AtomicU64>, idle: watch::Receiver<bool> */ }
impl Tts {
    pub fn start(cfg: TtsConfig) -> anyhow::Result<Tts>;   // spawns worker + player thread; enabled=false → no-op speaker
    pub fn speak(&self, sentence: &str);                   // assign id, send request
    pub fn stop(&self);                                    // drop queued/pending, silence now
    pub async fn wait_idle(&self);                         // resolves when nothing pending or playing
    pub fn is_speaking(&self) -> bool;
}
```
Internals:
- A tokio task owns the worker's stdin and writes requests.
- A tokio task reads stdout: header lines (`READY`, `AUDIO id len` + exact bytes, `ERR id msg`) → `PlayerMsg::Audio(id, Vec<u8>)` / `PlayerMsg::Skip(id)` over a `std::sync::mpsc` channel.
- A dedicated std thread owns the rodio `OutputStream` + `Sink` (they are `!Send`). It keeps `next_play: u64` and a `BTreeMap<u64, Vec<u8>>`, and appends audio strictly in id order. `PlayerMsg::Stop(floor)` does `sink.clear(); sink.play();` drops pending ids below `floor`, and sets `next_play = floor`. Every 30 ms it updates the `idle` watch: `next_play == next_id && sink.empty()`.
- If the worker exits, it restarts once. After that, speech is disabled and a single `tracing::warn!` says "voice offline".

- [ ] **Step 1: Unit-test the frame reader.** Factor `parse_frames(reader: impl AsyncBufRead) -> impl Stream<PlayerMsg>`, or a function that reads one frame. Test it with an in-memory `b"READY\nAUDIO 1 3\nabcERR 2 boom\n"` → `[Audio(1, b"abc"), Skip(2)]`.
- [ ] **Step 2:** `cargo test -p glide-voice` → FAIL, then implement, then PASS.
- [ ] **Step 3: Live check (ignored test, needs network + audio).** `tts_live_speaks_two_sentences`: start with `python = <data_dir>/tts-venv/bin/python`, speak "Testing one." and "Testing two.", `wait_idle` with a 20 s timeout. Run it after Task 8's `glide setup`: `cargo test -p glide-voice -- --ignored`.
- [ ] **Step 4: Commit** `feat(voice): persistent edge-tts worker with ordered, interruptible playback`

---

### Task 6: Config, paths, prompt

**Files:** `crates/glide-core/src/{lib.rs,config.rs,paths.rs,prompt.rs}`

- `paths.rs`: `config_dir()` = `dirs::config_dir()/glide`; `data_dir()` = `dirs::data_dir()/glide`; `runtime_dir()` = `$XDG_RUNTIME_DIR` or `/tmp/glide-$USER`; `socket_path()` = `runtime_dir()/glide.sock`; `tts_venv_python()` = `data_dir()/tts-venv/bin/python`.
- `config.rs`: the struct mirrors spec §4 (`backend.active`, `backend.claude.{bin,model,effort}`, `voice.{tts,tts_voice,tts_rate,tts_python}`, `session.idle_reset_min`; the other spec keys are added in their own steps). Uses `#[serde(default)]` everywhere. `Config::load()` reads `config_dir()/config.toml`, falling back to defaults when the file is missing. `Config::default_toml()` serializes the defaults for `glide setup`. Defaults: claude `bin="claude"`, `model="sonnet"`, `effort=None`; `tts=true`, `tts_voice="en-IN-NeerjaNeural"`, `tts_rate="+10%"`.
- `prompt.rs`: `pub const VOICE_PROMPT: &str` = "You are Glide, a voice assistant controlling this Linux computer for the user. Your replies are spoken aloud: answer in 1–2 short, plain sentences, no markdown, no lists, no code blocks unless asked. Say what you did, not how. Prefer shell commands and opening apps over anything else. If you cannot do something with your available tools, say so in one sentence."
- Step-1 allowed tools (read-only, spec rule 3): `["Read","Glob","Grep","WebSearch","WebFetch"]`.

- [ ] **Step 1: Failing test:** `toml::from_str::<Config>("[backend.claude]\nmodel = \"haiku\"\n")` gives `model == "haiku"`, `tts_voice == "en-IN-NeerjaNeural"`, `active == "claude"`; and `Config::default_toml()` round-trips.
- [ ] **Step 2:** FAIL → implement → `cargo test -p glide-core` PASS.
- [ ] **Step 3: Commit** `feat(core): config, paths, voice prompt`

---

### Task 7: Runtime (turn queue, events, stop)

**Files:** `crates/glide-core/src/runtime.rs`

```rust
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    TurnStarted { turn: u64, text: String },
    AssistantDelta { turn: u64, text: String },
    Activity { turn: u64, text: String },
    TurnEnded { turn: u64, outcome: String },        // "done" | "cancelled" | "error: …"
}
pub struct Runtime { /* queue tx, events: broadcast::Sender<UiEvent>, current cancel token, tts, next_turn */ }
impl Runtime {
    pub fn start(backend: Box<dyn Backend>, tts: Tts) -> Arc<Runtime>;  // spawns the turn loop + warms backend
    pub fn submit(&self, text: String) -> u64;                           // queue; returns turn id
    pub fn stop(&self);                                                  // cancel current, clear queue, tts.stop()
    pub fn subscribe(&self) -> broadcast::Receiver<UiEvent>;
    pub async fn wait_speech_idle(&self);
}
```
Turn loop: pop a turn and emit `TurnStarted`. Create a fresh `CancellationToken` and store it. `tokio::join!` the backend `send` with a consumer:
- `TextDelta` → `AssistantDelta` + splitter → `tts.speak` per sentence.
- `ToolUse` → `Activity("{name}: {summary}")`.
- `Done`/`Cancelled`/`Error` → splitter flush (not on Cancelled), then `TurnEnded`.
`stop()` drains the queue, emitting `TurnEnded{cancelled}` for each queued turn.

Construction helper `glide_core::build_runtime(cfg: &Config) -> anyhow::Result<Arc<Runtime>>` builds `ClaudeCode` (`cwd = $HOME`, `VOICE_PROMPT`, step-1 tools) and `Tts` (python = `cfg.voice.tts_python` or `paths::tts_venv_python()`).

- [ ] **Step 1: Failing test with a FakeBackend** (`#[cfg(test)]`). It replays `TextDelta "Hi. "`, `ToolUse{Read, a.txt}`, `TextDelta "Bye."`, `Done`. Use a `Tts` with `enabled=false`. Assert the event order is `TurnStarted, AssistantDelta, Activity("Read: a.txt"), AssistantDelta, TurnEnded{done}`. A second test: a FakeBackend that waits until cancelled; `submit` ×2 then `stop()` → both turns end `cancelled`.
- [ ] **Step 2:** FAIL → implement → `cargo test -p glide-core` PASS.
- [ ] **Step 3: Commit** `feat(core): runtime turn queue with streaming speech and stop`

---

### Task 8: CLI: daemon, say, stop, status, setup

**Files:** `cli/src/{main.rs,ipc.rs,print.rs}`

- `ipc.rs`: `Request` = `{"cmd":"say","text":…} | {"cmd":"stop"} | {"cmd":"status"}`; the daemon replies with `UiEvent` JSON lines and, for status, `{"type":"status","busy":bool,"backend":"claude"}`. For `say`, the server subscribes **before** submitting, forwards events with the matching `turn` until `TurnEnded`, and then closes.
- `glide daemon`: if `socket_path()` accepts a connection, exit with "already running". Otherwise remove the stale file, bind, `build_runtime`, and serve each connection in a task. Handle Ctrl-C: remove the socket and exit.
- `glide say <text…>`: connect to the daemon if one is running; otherwise build an in-process runtime, run the turn, print, `wait_speech_idle` (max 60 s), and exit. `--no-voice` disables TTS for in-process mode.
- `glide stop` / `glide status`: daemon only; print "glide daemon is not running" otherwise.
- `glide setup`: `uv venv <data_dir>/tts-venv` (if missing) then `uv pip install -p <venv> edge-tts`; write the default config if missing; print `claude --version`, or a hint to install and log in. If `uv` is missing, print a hint to install it.
- `print.rs`: `› <text>` for TurnStarted (bold), assistant deltas printed inline, `  ⚙ <activity>` (dim) on its own line, then a blank line on TurnEnded; non-done outcomes are shown in red.

- [ ] **Step 1: Test the ipc serde round-trip** (`Request` parse of each JSON form).
- [ ] **Step 2:** Implement; `cargo build --release`.
- [ ] **Step 3: End-to-end manual check**
```
./target/release/glide setup
./target/release/glide say "In one sentence, what is the capital of France?"   # in-process: hears the answer
./target/release/glide daemon &        # warm
time ./target/release/glide say "List the folders in my home directory, briefly."
time ./target/release/glide say "Which of those is the largest by name length?"  # follow-up keeps context
./target/release/glide stop; ./target/release/glide status
```
Expected: the answer is spoken; the second and third commands start replying in ≈1–2 s; the follow-up uses earlier context; `status` reports `busy:false`.
- [ ] **Step 4: Commit** `feat(cli): glide daemon/say/stop/status/setup`

---

## Done criteria for step 1
- `cargo test --workspace` passes; ignored live tests pass when run.
- `glide say` speaks Claude's reply, starting while the reply is still streaming.
- A warm daemon answers follow-ups with shared context.
- `glide stop` silences speech and cancels a running turn within ~2 s.
