# Glide

Talk to your computer; the AI agent you already have does the work. Linux first; macOS and Windows in early testing.

**[See it in pictures on the website →](https://siddhant-kashyap.github.io/Heimdall/)**

[![Glide listening, shown by the notch at the top of a GNOME desktop](site/img/desktop.webp)](https://siddhant-kashyap.github.io/Heimdall/)

Glide is a fast, open-source voice layer written in Rust. It ships no model of its own. It drives what you already use: **Claude Code**, **Codex**, a **local model** (Ollama, LM Studio, llama.cpp), or **any API** (OpenAI-compatible or Anthropic).

- **Voice in:** Parakeet TDT 0.6B speech-to-text runs on your machine (~0.2 s to understand a sentence). Use a hotkey (Super+G) or your own wake word ("hey glide"), which is off by default. "Hey Glide, what time is it?" works in one breath.
- **Talk over it:** start speaking while Glide is thinking or talking and it pauses to listen. Say "stop", change your mind ("make it shorter instead") or ask something else; it remembers what it was doing and how much you had heard. Glide's own voice is removed from the microphone (PipeWire's WebRTC echo canceller). Turn it off with `barge_in = false` under `[voice]`.
- **Voice out:** Edge TTS, spoken sentence by sentence as the reply streams. Voices: Andrew, Ava, Neerja, Prabhat.
- **Safe autonomy:** safe actions just run. Risky ones (delete, overwrite, sudo, installs, …) ask "Should I …?" first; answer by voice, by click or with `glide confirm`. Every action is logged.
- **Screen control:** the agent reads the focused window as text through accessibility (AT-SPI) and presses buttons by number, which is fast and exact. When an app has no accessibility info, it falls back to screenshots and clicks, typing, scrolling, shortcuts, switching windows and opening apps. This works through Glide's GNOME Shell extension, so there are no portal permission prompts. Clicks on things like Send, Delete or Pay, and anything typed into a terminal, go through the same safety check.
- **Local models and APIs get the same tools:** the built-in agent loop connects to Glide's MCP server, so a local model with vision can see the screen too.
- **Immersive mode:** Shift+Super+I opens a full-screen camera view with your apps floating as orbs. Pinch one to grab it, drag it, then spread your fingers to open it. Opening an app keeps hand control running on the desktop: pinch a window to move it, pinch with both hands to resize it, drop it on Minimize / Close / Maximize. Both open palms bring the launcher back; Shift+Super+I again (from the launcher) turns hand control off. Hand tracking (MediaPipe) runs on your machine; the camera never leaves it.
- **The notch:** a small island under the GNOME top bar that shows Glide listening (live waveform), thinking, speaking or asking.

## Glide on your Android phone (early test version)

<img src="site/img/android-qr.png" width="200" alt="QR code that downloads Glide for Android">

1. Scan the code with your phone's camera, or [download the app](https://github.com/Siddhant-Kashyap/Heimdall/releases/latest/download/glide-android.apk).
2. Open the downloaded file. Android asks you to allow installs from your browser, because the app isn't from the Play Store. Allow it, then tap **Install**.
3. Open Glide and follow the steps. You need Android 12 or newer.
4. Choose its brain:
   - **My laptop:** no API key needed. Glide on your computer does the thinking with the agent you already use there. See [Pair your phone](#pair-your-phone).
   - **An API key** from Anthropic, OpenAI or OpenRouter. The service charges you for use.

Tap the floating orb and say "open YouTube", "set a timer for 5 minutes" or "text Maya I'm late". You press the final Send or Call button. The [full version](#let-it-use-your-apps) can also work inside your other apps. To build it yourself, see [android/README.md](android/README.md).

### Pair your phone

Glide must be [installed](#install-and-run) and running on the computer, and both devices need the internet. They don't have to be on the same Wi-Fi.

1. On the computer, run `glide pair`. It shows four words.
2. On the phone, choose **My laptop**, type the four words and tap **Pair**.
3. Back on the computer, answer `y`.

Now you can say "open YouTube" (on the phone) or "what's in my Downloads folder on my laptop?" (on the computer). Risky steps on the computer, such as deleting a file, ask you on the phone first. The computer has to be on and awake.

`glide phones` lists paired phones and `glide unpair "<name>"` removes one. A paired phone can use your computer's agent, so unpair a phone you lose.

The two connect directly when they can, using [iroh](https://www.iroh.computer). Otherwise the traffic goes through iroh's public relays, which can't read it.

### Let it use your apps

With this on, Glide reads the screen, taps, types and scrolls for you, so you can say "read my latest email" or "reply to Maya: see you at 1".

This needs the **full version**. The normal download leaves it out, because Google Play Protect may block browser downloads that ask for Android's Accessibility permission; scam apps abuse it.

Build the full version and install it with a USB cable, over the normal one (see [android/README.md](android/README.md)). Turn on **USB debugging** on the phone first, and off again afterwards. Play Protect may still object; the decision is Google's.

1. In the Glide app, open **Settings**, find **Use my apps** and tap **Open Accessibility**. Turn on Glide there.
2. If Android says "Restricted setting": tap **Open App info** in Glide, then **⋮** at the top right, then **Allow restricted settings**. Do step 1 again.

How it stays in bounds:

- It looks at the screen only while it works on something you asked for. What it reads goes to your AI. Hold the bubble to stop it.
- It asks **Yes / No** before buttons such as Send, Pay, Order, Call or Delete, and does nothing without a yes. These rules run on the phone, so the AI can't skip them.
- It never types passwords, PINs, card numbers or one-time codes, and never answers permission windows.
- It recognises risky buttons by the names apps give them. An app that names a button misleadingly could get past that, so watch it with money and messages.
- Some apps, such as banking apps, may refuse to work while an accessibility service is on, or hide their screens from it.

## Glide Remote: any phone or browser (early test version)

Glide Remote is a web app that controls your computer from an iPhone, an Android phone or any browser. Nothing to install from a store. Everything you ask happens on the computer; the remote can't touch the phone it runs on.

1. On the computer, run `glide pair`. It shows four words.
2. Open **[Glide Remote](https://siddhant-kashyap.github.io/Heimdall/remote/)**, type the four words and tap **Pair**.
3. Back on the computer, answer `y`.

To keep it on your home screen: in Safari, **Share → Add to Home Screen**; in Chrome, **⋮ → Add to Home screen** or **Install app**.

Type a request, or hold the microphone button and speak, and Glide answers out loud. Risky steps, such as deleting a file, ask **Yes / No** on the remote first. The computer has to be on and awake.

- Speaking uses the browser's own speech recognition, so Chrome sends your voice to Google. On iPhone it may not work in the home-screen app; type instead for now.
- The browser keeps the remote's key, so anyone who can use that browser can use the remote. **⋯ → Forget this computer** removes it from the browser; `glide unpair "<name>"` cuts it off on the computer.
- In a browser, all traffic goes through [iroh](https://www.iroh.computer)'s public relays, encrypted end to end, which adds about a third of a second each way.

## On a Mac or a Windows PC (early test version)

Glide on macOS and Windows listens only when you press its shortcut: there's no wake word and no talking over it. It sits in the menu bar (Mac) or the notification area (Windows), and [Glide Remote](#glide-remote-any-phone-or-browser-early-test-version) works with it as on Linux. Screen control uses the system's accessibility interface (the Accessibility API on a Mac, UI Automation on Windows) with screenshots as the fallback, and the same safety checks apply.

| Do this | Mac | Windows |
|---|---|---|
| talk | **Option+Space** | **Ctrl+Alt+G** |
| stop | **Shift+Option+Space** | **Shift+Ctrl+Alt+G** |

Change them with `shortcut` and `stop_shortcut` under `[voice]` in the config file.

### Install from a release

Once a release is published:

```sh
# Mac (Apple Silicon or Intel)
brew install siddhant-kashyap/glide/glide
glide setup                    # speech model, then helps you choose and install an agent
brew services start glide      # starts Glide now and at every login
```

```powershell
# Windows 10 or 11, in PowerShell
irm https://siddhant-kashyap.github.io/Heimdall/install.ps1 | iex
```

On a Mac, allow Glide when macOS asks about the **microphone**, **Accessibility** (to click and type) and **Screen Recording** (to see the screen). `glide status` lists anything still missing.

### Or build it yourself

You need Rust ([rustup.rs](https://rustup.rs)) and a C toolchain: on a Mac, `xcode-select --install`; on Windows, Visual Studio Build Tools with "Desktop development with C++". Then:

```sh
git clone https://github.com/Siddhant-Kashyap/Heimdall.git
cd Heimdall
cargo build --release
./target/release/glide setup
./target/release/glide install     # Mac: a LaunchAgent; Windows: starts at sign-in, no console window
```

On Windows, run the same with `.\target\release\glide.exe`. The log is in `~/Library/Logs/glide.log` on a Mac and `%LOCALAPPDATA%\glide\glide.log` on Windows.

## Install and run on Linux

### What you need

- Linux on an x86-64 PC with **GNOME 45 or newer on Wayland**, and PipeWire for sound. The commands below are for Ubuntu 24.04 or newer; on another distribution, install the same packages under its own names.
- A microphone, an internet connection (for the spoken voice and for cloud agents) and a few GB of free disk space for the build and the speech model. Glide uses about 1 GB of memory while it runs.
- One agent: [Claude Code](https://code.claude.com/docs) (the default), Codex, a local model server such as Ollama, or an API key.
- Only for immersive mode: a webcam and Chrome or Chromium.

### 1. Install the system packages

```sh
sudo apt update
sudo apt install -y git curl build-essential pkg-config libasound2-dev pipewire-bin libspa-0.2-modules
```

### 2. Install Rust

```sh
curl -sSf https://sh.rustup.rs | sh -s -- -y
```

Close the terminal and open a new one, so it finds it.

### 3. Set up your agent

For Claude Code, install it and log in once:

```sh
curl -fsSL https://claude.ai/install.sh | bash
claude      # log in, then type /exit
```

To use something else, see [Choose the agent](#choose-the-agent) after step 5.

### 4. Download and build Glide

```sh
git clone https://github.com/Siddhant-Kashyap/Heimdall.git
cd Heimdall
cargo build --release        # about 5 minutes the first time
```

### 5. Set up and install

```sh
./target/release/glide setup      # downloads the speech model (about 480 MB, one time)
./target/release/glide install    # starts Glide now and at every login; adds the shortcuts and the notch
```

`setup` ends by suggesting `glide hotkeys`; you can skip that, because `install` does it.

### 6. Log out and back in

GNOME only finds the notch and screen control after a new login. Then press **Super+G** and speak.

| Do this | To |
|---|---|
| **Super+G** | talk |
| **Shift+Super+G**, or say "stop" | stop Glide |
| **Shift+Super+I** | open or close immersive mode |

### Use a wake word (optional)

```sh
glide wake "jarvis"                # any phrase you like; `glide wake --off` turns it off
systemctl --user restart glide
```

The microphone then stays open while you are logged in. Listening for the phrase happens on your computer.

### Choose the agent

```sh
glide use claude
glide use codex
glide use api --url http://localhost:11434/v1 --model qwen3:8b                                  # Ollama
glide use api --url https://openrouter.ai/api/v1 --model MODEL --key-env OPENROUTER_API_KEY     # any API
systemctl --user restart glide     # needed after each switch
```

Or let `glide setup --agent` walk you through it: it installs Claude Code, Codex or Ollama if you say yes, and keeps an API key in your system keychain (GNOME Keyring, the macOS Keychain or Windows Credential Manager), where the background daemon can read it. With `--key-env`, the key comes from that environment variable instead; Glide runs in the background, so it doesn't see keys exported in `~/.bashrc`: put the key in `~/.config/environment.d/glide.conf` as `OPENROUTER_API_KEY=...`, then log out and back in.

### If something does not work

| Problem | Try |
|---|---|
| Nothing happens | `systemctl --user status glide`, then the log: `journalctl --user -u glide -f` |
| `glide: command not found` | Open a new terminal, or run `~/.local/bin/glide` |
| No notch, or Glide cannot control windows | Log out and back in, then `gnome-extensions enable glide@glide.local` |
| The build fails on `alsa-sys` | Repeat step 1: `pkg-config` or `libasound2-dev` is missing |
| It cannot find `claude` or `codex` | Glide looks in `~/.local/bin`, `~/.cargo/bin`, `~/.npm-global/bin`, `~/.bun/bin`, `/usr/local/bin` and `/usr/bin`. If yours is elsewhere (nvm, for example), put its full path in `bin` under `[backend.claude]` or `[backend.codex]` in `~/.config/glide/config.toml` |

### Update or remove

```sh
git pull && cargo build --release && ./target/release/glide install    # update, from the Heimdall folder
glide uninstall                                                         # remove; keeps your settings and models
```

After an update, log out and back in to load a changed notch.

## Everyday commands

```sh
glide say "how big is my Downloads folder?"   # type instead of talk
glide voice ava                                # andrew · ava · neerja · prabhat
glide immersive                                # hand-gesture mode (needs Chrome or Chromium)
```

Immersive mode shows your GNOME favourites plus the web shortcuts in `~/.config/glide/config.toml`:

```toml
[immersive]
hotkey = "<Shift><Super>i"
sites = [{ name = "X", url = "https://x.com", glyph = "𝕏" }, { name = "YouTube", url = "https://youtube.com", glyph = "▶" }]
```

## Status

Linux (GNOME, Wayland) works today. macOS and Windows build and pass their tests on every change and are being tested on real machines. Planned next: a floating status island on macOS and Windows, then a desktop app for settings and history. An early Android app is available; next it gets a small offline mode.

Tests: `cargo test --workspace` and `node immersive/gestures.test.mjs`. The design is in `docs/superpowers/specs/`.

## License

MIT. See [LICENSE](LICENSE).
