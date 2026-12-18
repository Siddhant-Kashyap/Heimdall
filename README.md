# Glide

Talk to your Linux computer; the AI agent you already have does the work.

Glide is a fast, open-source voice layer written in Rust. It ships no model of its own. It drives what you already use: **Claude Code**, **Codex**, a **local model** (Ollama, LM Studio, llama.cpp), or **any API** (OpenAI-compatible or Anthropic).

- **Voice in:** Parakeet TDT 0.6B speech-to-text runs on your machine (~0.2 s to understand a sentence). Use a hotkey (Super+G) or your own wake word ("hey glide"), which is off by default. "Hey Glide, what time is it?" works in one breath.
- **Talk over it:** start speaking while Glide is thinking or talking and it pauses to listen. Say "stop", change your mind ("make it shorter instead") or ask something else; it remembers what it was doing and how much you had heard. Glide's own voice is removed from the microphone (PipeWire's WebRTC echo canceller). Turn it off with `barge_in = false` under `[voice]`.
- **Voice out:** Edge TTS, spoken sentence by sentence as the reply streams. Voices: Andrew, Ava, Neerja, Prabhat.
- **Safe autonomy:** safe actions just run. Risky ones (delete, overwrite, sudo, installs, …) ask "Should I …?" first; answer by voice, by click or with `glide confirm`. Every action is logged.
- **Screen control:** the agent reads the focused window as text through accessibility (AT-SPI) and presses buttons by number, which is fast and exact. When an app has no accessibility info, it falls back to screenshots and clicks, typing, scrolling, shortcuts, switching windows and opening apps. This works through Glide's GNOME Shell extension, so there are no portal permission prompts. Clicks on things like Send, Delete or Pay, and anything typed into a terminal, go through the same safety check.
- **Local models and APIs get the same tools:** the built-in agent loop connects to Glide's MCP server, so a local model with vision can see the screen too.
- **Immersive mode:** Shift+Super+I opens a full-screen camera view with your apps floating as orbs. Pinch one to grab it, drag it, then spread your fingers to open it. Opening an app keeps hand control running on the desktop: pinch a window to move it, pinch with both hands to resize it, drop it on Minimize / Close / Maximize. Both open palms bring the launcher back; Shift+Super+I again (from the launcher) turns hand control off. Hand tracking (MediaPipe) runs on your machine; the camera never leaves it.
- **The notch:** a small island under the GNOME top bar that shows Glide listening (live waveform), thinking, speaking or asking.

## Quick start

```sh
cargo build --release
./target/release/glide setup      # speech models + Edge TTS (one time)
./target/release/glide install    # background daemon, Super+G shortcut, notch
```

Then press **Super+G** and speak. **Shift+Super+G** (or saying "stop") stops Glide.

```sh
glide say "how big is my Downloads folder?"   # type instead of talk
glide use codex                                # or: claude, api --url … --model …
glide voice ava                                # andrew · ava · neerja · prabhat
glide wake "hey glide"                         # optional wake word (keeps the microphone open)
glide immersive                                # hand-gesture mode (needs Chrome or Chromium)
```

Immersive mode shows your GNOME favourites plus the web shortcuts in `~/.config/glide/config.toml`:

```toml
[immersive]
hotkey = "<Shift><Super>i"
sites = [{ name = "X", url = "https://x.com", glyph = "𝕏" }, { name = "YouTube", url = "https://youtube.com", glyph = "▶" }]
```

## Status

Linux (GNOME, Wayland) works today. Planned next: a desktop app for settings and history, then macOS and Android.

Tests: `cargo test --workspace` and `node immersive/gestures.test.mjs`. The design is in `docs/superpowers/specs/`.

## License

MIT. See [LICENSE](LICENSE).
