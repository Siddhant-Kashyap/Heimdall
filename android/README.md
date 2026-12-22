# Glide for Android (early)

A floating bubble you can talk to over any app. Android 12 or newer.

It can open apps and web pages, start directions, set alarms and timers, control media, look up contacts, and prepare calls, texts and emails. The full version, with its accessibility service on, also reads the screen and taps, types and scrolls in other apps, and asks before risky steps. It thinks with the agent on your paired computer (`glide pair`), or with your own API key: Anthropic, OpenAI, OpenRouter, or any OpenAI-compatible address.

## Build

Needs Android Studio's SDK (platform 36), NDK 27, Rust, and Java 17 or newer.

```sh
export ANDROID_HOME=~/Android/Sdk
./gradlew :app:assembleStandardDebug     # without screen control, like the QR download
./gradlew :app:assembleFullDebug         # with screen control
./gradlew :app:testFullDebugUnitTest     # tests
adb install -r app/build/outputs/apk/full/debug/app-full-debug.apk
```

Screen control is in `Touch.kt` (the service), `Hands.kt` (the steps), `ScreenText.kt` (screen to text) and `Risk.kt` (what it asks about, and what it never does). The conversation runs in Rust (`../crates/glide-mobile`, and `../crates/glide-link` for the connection to the computer); `build-rust.sh` compiles it and generates the Kotlin bindings as part of the Gradle build. The design is in `../docs/superpowers/specs/2026-12-22-glide-android-design.md`.

Release builds are signed when `~/.local/share/glide-signing/keystore.properties` exists (or the file named by `GLIDE_SIGNING`). Without it, the release builds are unsigned.
