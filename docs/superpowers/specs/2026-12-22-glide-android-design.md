# Glide for Android: design

Status: approved 2026-12-22. **The `full` build (GitHub APK) comes first; the `play` build is on hold.** Sections about `play` stay as the record of how it would be added: screen control lives in its own module so that a build without it remains possible. Supersedes the "Android: Tauri 2 mobile, Moonshine" note in `2026-12-18-glide-design.md`.

## 1. Goal

Talk to a floating bubble on the phone. Glide acts on the phone, or on the paired laptop, using whichever AI is available.

One Kotlin project, two builds:

| | `play` | `full` |
|---|---|---|
| Distribution | Google Play | APK on GitHub Releases |
| Bubble, voice, app actions, laptop link | yes | yes |
| Inside other apps | **points**, the user taps | **taps, types and scrolls** |
| Reads the screen with | screen capture | accessibility tree, plus screenshots |
| Accessibility service | not in the build at all | yes |

Why: Play forbids using the Accessibility API for an app that "autonomously initiates, plans, and executes actions or decisions" (Play Console Help 16585319, 10964491). This holds wherever the model runs.

**Not in v1:** wake word, default-assistant role, hand gestures, controlling the phone by voice from the laptop, iOS, tablets.

## 2. Decisions

| Topic | Decision |
|---|---|
| App | Kotlin, Jetpack Compose. minSdk 31, tested on Android 13+ |
| Shared logic | Glide's Rust, through UniFFI |
| Start | Floating bubble |
| AI, in order | Paired laptop's Claude Code → API key → small model on the phone |
| Pairing | Code or QR, once. iroh connects directly and falls back to a relay |
| Speech to text | Android's on-device recognizer; the system recognizer if there is none, after telling the user it may use the internet |
| Voice | Android's text-to-speech in both builds. Edge voices are an option in `full` only: the endpoint is unofficial, so a store app should not depend on it |

## 3. Parts

**Rust**
- `glide-shared` (new, extracted): the risk rules from `glide-mcp/rules.rs` and the interruption context from `glide-core/convo.rs`. No desktop dependencies. The laptop uses it too, so behaviour stays the same.
- `glide-backends` (existing): the API loop gains an in-process tool interface next to its MCP client. Claude and Codex process code goes behind a `cli` feature that Android leaves off.
- `glide-link` (new): iroh endpoint, pairing and the message protocol. Used by both sides.
- `glide-mobile` (new): the UniFFI surface. Kotlin sees `ask(text)`, `interrupt(heard)`, `answer(yes)`, `pair(code)`, an event callback and a `PhoneTools` callback.

**Kotlin** (`android/`)
- `app`: onboarding, settings, history, activity log.
- `bubble`: overlay and foreground service. States match the notch: idle, listening, thinking, speaking, asking.
- `voice`: recognizer and speech output behind small interfaces.
- `actions`: phone tools that use public intents.
- `pointer` (`play`): screen capture and the pointer overlay.
- `touch` (`full` source set only): the accessibility service.

`pointer` and `touch` implement one `Screen` interface (`look`, `act`). The rest of the app does not know which one is present.

## 4. Tools the AI gets

- **Both builds:** open an app, open a link, start navigation, set an alarm or timer, control media, open the dialer with a number, draft an SMS or email, share text, open a settings page. Calls and messages are only ever prepared; the user presses the final button.
- **`play`:** `look_at_screen`, `point_at(x, y, label)`.
- **`full`:** `read_screen`, `tap(element)`, `type`, `scroll`, `back`, `home`, `screenshot`.
- **When paired:** the laptop's existing Glide tools.

App lists come from a launcher-intent query, so `QUERY_ALL_PACKAGES` is not needed.

## 5. How a request runs

1. Tap the bubble and speak. The recognizer returns text.
2. The AI is the one chosen in settings: the laptop or an API key. Falling back from one to the other automatically is not built yet.
3. **Laptop:** the text goes over the link. The laptop runs a separate Claude session for the phone, with the laptop tools and the phone's tools. Calls to phone tools travel back over the link and run on the phone.
   **API key:** the same loop as the laptop's API backend runs in Rust on the phone.
   **Phone model:** a short list of app actions only. No screen use.
4. Replies stream back and are spoken sentence by sentence.
5. Tapping the bubble interrupts. The context records how much was heard, as on the laptop. Talking over it without a tap is not in v1.

### Pointing (`play`)

Android shows its own screen-capture consent at the start of each session, and a persistent notification while it runs. Glide captures one frame only when the AI calls `look_at_screen`. The image goes to the chosen AI, so that model must accept images; if it does not, Glide says so. The pointer moves to the spot with a short label. Glide looks again when the user taps "Next" on the bubble or says so. Protected screens (banking, passwords) come back black; Glide says it cannot see them.

### Real taps (`full`)

The accessibility tree comes first, as numbered elements like the laptop's `read_screen`; a screenshot is the fallback. The element is checked again just before the tap: if it moved or changed, Glide re-reads the screen instead of tapping.

## 6. Pairing and the link

- `glide pair` shows a four-word code, valid for 5 minutes and one use. (A QR code may follow.)
- The code also yields a proof the phone must present, because the lookup service can see the address but not the code.
- The four words (44 bits, stretched with Argon2id) derive a temporary iroh key, so the phone can work out where to connect. Two words and a number would be guessable, so the code is longer than first sketched.
- The laptop then asks "Pair with <phone name>?". Only after a yes do both store each other's permanent public key.
- After that, only stored keys can connect. `glide unpair` or the app's settings remove one at once.
- Traffic is encrypted end to end. Relays see addresses, timing and size, not content.

**Relays.** iroh's public relays are free, but their documentation describes them as for development and testing, with no uptime promise. Beta uses them. Before the Play release we choose iroh's shared relays (needs an API key) or our own. The relay address is a setting.

## 7. Safety and privacy

- The same risk rules run where the action happens: phone actions on the phone, laptop actions on the laptop. A remote request cannot skip them.
- Risky steps (send, pay, delete, install, change security settings) ask first, on the bubble, by tap or voice. No answer in 30 s means no.
- Text read from the screen is untrusted: it can never approve an action or change the rules.
- `full` refuses to type into password fields and to act on Glide's own confirmation, permission dialogs, or accessibility settings.
- Laptop control needs the phone unlocked. An optional setting asks for a fingerprint first.
- API keys are encrypted with an Android Keystore key and are never logged or sent to the laptop.
- No analytics and no server of ours. A page on the website is the privacy policy Play requires.

## 8. When things go wrong

| Case | What happens |
|---|---|
| No AI available | "I can't reach an AI", with buttons to pair or add a key |
| Laptop drops mid-task | Stop, say what was done, offer to retry. Never repeat an action silently |
| Permission missing or revoked | Name it and open the exact settings page |
| App killed by battery saver | The bubble comes back when the app is opened; onboarding explains the battery setting |
| API error or limit | Say it in plain words; keep the request for a retry |

## 9. Store and install rules

- **Play:** prominent disclosure and declarations for the foreground service types (microphone, media projection) and the overlay. A test on the built `play` bundle fails if it contains an accessibility service. Current rules for AI-generated content and data safety are re-read before submission. Approval is Google's decision.
- **GitHub APK:** sideloaded apps must be allowed "restricted settings" before the accessibility service can be turned on; onboarding shows how. Google is rolling out developer verification for apps outside Play (four countries since September 2026, worldwide planned for 2027), so the app should be registered to a verified developer account. That needs the owner's identity and is their step.
- Separate application IDs, so both can be installed together.

## 10. Testing

- Rust: unit tests for rules, router, pairing (wrong, expired and reused codes) and the protocol; two in-process iroh endpoints for the link. All existing tests must still pass after the extraction.
- Kotlin: unit tests with a fake `Screen` and fake voice; emulator tests for the bubble, permissions and app actions.
- `full`: a small test app with known buttons, including one that moves just before the tap and one password field.
- By hand on a real phone: voice, relay over mobile data, screen capture, battery use over a day.

## 11. Build order

Each step ends with something usable, and gets its own plan.

1. **It talks:** app, bubble, voice, API key, app actions. *Done (0.1.0).*
2. **It links:** pairing, laptop's Claude, laptop control from the phone. *Moved ahead of taps: without it, someone with no API key cannot use the app at all. Done (0.2.0).*
3. **It taps:** accessibility service, screen reading, real taps. *Done (0.3.0). The risk rules run on the phone, not on the laptop. Since 0.3.1 only the `full` flavor has the service: Play Protect blocks it as a browser download in India.*
4. **It works offline:** small phone model.
5. **Release:** signed APK on GitHub, install guide, website section.

On hold: the `play` build (pointer, declarations, listing).

## 12. To prove first

- **Microphone from the bubble.** Android limits microphone use by apps in the background. Step 1 starts with a small test: a foreground service started while the app is visible. Fallback: a bubble tap opens a transparent screen that listens.
- **Pointing accuracy.** If the `play` build resumes, it starts by measuring how often each model points at the right button on 20 screens. Below 85%, we rethink before building the overlay.
- **iroh on mobile data,** including battery cost while idle. Fallback: connect only when the bubble is tapped.
- **Phone model quality.** Step 4 is dropped if it cannot pick the right app action at least 9 times in 10.
