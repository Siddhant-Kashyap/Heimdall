# Testing on a Mac and a Windows PC

Everything here builds and passes its unit tests on GitHub's macOS and Windows machines. These
checks are the parts only a real computer can show: sound, shortcuts, permissions, the tray,
and screen control. Note what happens at each step; when something fails, the log usually says
why (`~/Library/Logs/glide.log` on a Mac, `%LOCALAPPDATA%\glide\glide.log` on Windows).

## Build

Mac: `xcode-select --install`, then Rust from https://rustup.rs.
Windows: Visual Studio Build Tools with "Desktop development with C++", then Rust from
https://rustup.rs.

```sh
git clone https://github.com/Siddhant-Kashyap/Heimdall.git
cd Heimdall
git checkout desktop-mac-windows
cargo build --release
```

## 1. Setup

- [ ] `glide setup` downloads the voice detector and the speech model (about 480 MB).
- [ ] It finds Claude Code / Codex if installed, and says which agent Glide uses.
- [ ] `glide setup --agent`, choice 3, any service: the key prompt hides what you type, and
      the key lands in the Keychain / Credential Manager (search for "glide").
- [ ] Choice 4 (local model): it offers to install Ollama (`brew install ollama` / winget),
      shows the command first and does nothing on "n".
- [ ] Put the agent back with `glide setup --agent`, choice 1.

## 2. Speaking and listening, in a terminal first

- [ ] `glide say --local "hello"`: you hear the reply in the Ava voice.
- [ ] `glide listen`: say "what time is it?"; it prints what it heard, then answers aloud.
      Mac: macOS asks once for the microphone for your terminal app.

## 3. The daemon in a terminal

`glide daemon` (leave it running; a second terminal for the rest):

- [ ] A Glide icon appears in the menu bar / notification area. Mac: no Dock icon.
- [ ] Mac: macOS asks for Accessibility and Screen Recording for **glide**. Allow both; then
      `glide status` lists no ✗ lines. (Screen Recording may need the daemon restarted.)
- [ ] Press **Option+Space** / **Ctrl+Alt+G**: the icon turns to listening; ask "what time is
      it?". The icon shows thinking, then speaking, and you hear the answer.
- [ ] Press the shortcut while it speaks, or **Shift+Option+Space** / **Shift+Ctrl+Alt+G**:
      it stops.
- [ ] The tray menu: Talk and Stop work; Quit ends the daemon.
- [ ] `glide status` in the second terminal answers while the daemon runs.

## 4. Safety

- [ ] "Delete the file test.txt on my Desktop" (make one first): Glide asks "Should I …?";
      the tray menu shows Yes / No; No leaves the file.
- [ ] The same with Yes deletes it.

## 5. Screen control

Ask, one at a time:

- [ ] "Open Calculator" (Mac: Calculator; Windows: Calculator).
- [ ] "What's on my screen?": a sensible description.
- [ ] "Type 12 times 3 in the calculator and tell me the answer."
- [ ] "Read the buttons in this window" with Finder / File Explorer focused: numbered elements.
- [ ] "Press the Back button" in a browser window.
- [ ] "Maximize this window", "minimize it", "switch to the terminal".
- [ ] Windows: in a window that is in the background, "focus Notepad" brings it forward.

## 6. Start at login

Quit the terminal daemon first.

- [ ] `glide install`. Mac: it prints where the LaunchAgent and log are. Windows: no console
      window appears; the tray icon does.
- [ ] Mac: allow the permissions again if asked (they belong to the installed copy at
      `~/.local/bin/glide`).
- [ ] Log out and back in (or restart): the icon is there and the shortcut works.
- [ ] Ask it to use Claude Code or Codex: it finds them even though they live in your own folders.
- [ ] Windows: `glide install` again while it runs replaces the running copy without an error.
- [ ] `glide uninstall`: Glide stops and doesn't start at the next login.

## 7. Glide Remote

- [ ] `glide pair` shows a QR code; scan it with the phone at
      https://siddhant-kashyap.github.io/Heimdall/remote/ and talk from the phone.

## 8. Releases (once a tag is pushed)

- [ ] Mac: `brew install siddhant-kashyap/glide/glide`, `glide setup`, `brew services start glide`.
- [ ] Windows: `irm https://siddhant-kashyap.github.io/Heimdall/install.ps1 | iex` in PowerShell.
