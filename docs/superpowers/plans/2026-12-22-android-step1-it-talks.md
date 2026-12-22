# Android step 1: "it talks" — implementation plan

**Goal:** an APK with a floating bubble. Tap it, speak, and Glide answers aloud and can open apps, set alarms, start navigation and prepare messages, using an API key.

**Architecture:** Rust runs the conversation (`glide-mobile`, UniFFI, on top of `glide-backends::ApiLoop`). Kotlin supplies ears, voice, phone tools and the bubble. A plain Kotlin `Session` class holds the state machine, so it can be tested without a phone.

**Tech:** Kotlin 2.2, Compose, AGP 8.13, Gradle 9.2, minSdk 31, NDK 27, UniFFI. ABIs: arm64-v8a (phones), x86_64 (emulator, debug only).

Not in this step: taps, laptop link, phone model, Edge voices.

## Tasks

- [x] **1. Shared crate.** Create `crates/glide-shared` with `convo.rs` (from glide-core) and `splitter.rs` (from glide-voice), both with their tests. The old crates re-export them. Check: `cargo test --workspace` passes with the same tests as before.
- [x] **2. In-process tools.** `glide-backends`: `trait ToolHost { tools(); call(name, args) }` and `ApiLoop::with_host(...)`. With a host, *only* host tools are offered: no shell, no files. Tests: a host tool round trip; `run_shell` is neither offered nor runnable with a host.
- [x] **3. `glide-mobile`.** `phone_tools.rs` (tool list and schemas), `lib.rs` (UniFFI): `Assistant::new(settings, tools, listener)`, `ask`, `interrupt(heard, stop)`, `reset`. Events: `Thinking`, `Activity`, `Sentence`, `Done`, `Failed`. Tests against a scripted HTTP server: sentences arrive in order; a tool call reaches the phone; interrupting silences the old turn and the next request carries the context.
- [x] **4. Build script.** `android/build-rust.sh`: builds the `.so` files with the NDK and generates the Kotlin bindings. Gradle runs it before compiling.
- [x] **5. App skeleton.** Gradle project, manifest, encrypted settings (Keystore AES-GCM).
- [x] **6. Phone tools** (`PhoneActions.kt`): public intents only. App-name matching is a pure function with unit tests.
- [x] **7. Ears and voice.** `SpeechRecognizer` (on-device first), `TextToSpeech` with "how much was heard".
- [x] **8. `Session`.** idle → listening → thinking → speaking → idle; tap while busy interrupts; unit tests with fakes.
- [x] **9. Bubble.** Microphone foreground service, draggable orb with the notch's colours, a text card beside it.
- [x] **10. Screens.** Permissions one at a time, AI settings, a text box to type instead of talk.
- [ ] **11. Try it** (emulator done; real phone to do) on an emulator against a scripted AI: open an app, set a timer, interrupt; screenshots. Then on the user's phone: the microphone check from spec section 12.

Commit after each group of tasks.
