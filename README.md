# Glide

Talk to your Linux computer; the AI agent you already have does the work.

Glide is a fast, open-source voice layer written in Rust. It ships no model of its own. It drives what you already use: **Claude Code**, **Codex**, a **local model** (Ollama, LM Studio, llama.cpp), or **any API** (OpenAI-compatible or Anthropic).

- **Voice in:** Parakeet TDT 0.6B speech-to-text runs on your machine (~0.2 s to understand a sentence). Use a hotkey (Super+G) or your own wake word ("hey glide"), which is off by default.
- **Voice out:** Edge TTS, spoken sentence by sentence as the reply streams. Voices: Andrew, Ava, Neerja, Prabhat.
- **Safe autonomy:** safe actions just run. Risky ones (delete, overwrite, sudo, installs, …) ask "Should I …?" first; answer by voice, by click or with `glide confirm`. Every action is logged.
- **Screen control:** the agent can see the screen and click, type, scroll, use shortcuts, switch windows and open apps. It works through Glide's GNOME Shell extension, so there are no portal permission prompts. Clicks on things like Send, Delete or Pay, and anything typed into a terminal, go through the same safety check.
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
glide wake "hey glide"                         # optional wake word
```

## Status

Linux (GNOME, Wayland) works today. Planned next: reading screen text through accessibility (AT-SPI), a desktop app, immersive hand-gesture mode, then macOS and Android. The design is in `docs/superpowers/specs/`.

## License

MIT. See [LICENSE](LICENSE).
