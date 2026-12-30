mod hotkeys;
mod install;
mod ipc;
mod local;
mod download;
mod print;
mod pair;
mod setup;
mod agents;
mod tray;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use glide_core::phone::{PairEvent, Phones};
use glide_core::{build_runtime, paths, Config, Runtime, UiEvent};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::error::RecvError;

use ipc::{Reply, Request};
use print::Printer;

#[derive(Parser)]
#[command(name = "glide", version, about = "Talk to your computer; an AI agent does the work.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run Glide in the background, keeping the agent warm.
    Daemon {
        /// Append everything the daemon prints to this file (used when it starts at sign-in
        /// on Windows, where there is no terminal).
        #[arg(long)]
        log_file: Option<std::path::PathBuf>,
    },
    /// Send a command as text (uses the daemon if running, otherwise runs once).
    Say {
        /// Do not speak the reply (only when running without the daemon).
        #[arg(long)]
        no_voice: bool,
        /// Run a separate one-off Glide here even if the daemon is running.
        #[arg(long)]
        local: bool,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Start listening (or finish listening early). Bind this to a hotkey.
    Toggle,
    /// Listen once from the microphone and act on it (without the daemon).
    Listen {
        /// Use a 16 kHz mono WAV file instead of the microphone (for testing).
        #[arg(long)]
        wav: Option<std::path::PathBuf>,
    },
    /// Install (or remove) the GNOME keyboard shortcuts for toggle and stop.
    Hotkeys {
        #[arg(long)]
        remove: bool,
    },
    /// Answer Glide's open question.
    Confirm {
        #[arg(value_parser = ["yes", "no"])]
        answer: String,
    },
    /// Stop what Glide is doing and saying.
    Stop,
    /// Show whether Glide is running and busy.
    Status,
    /// Download the speech models, write a default config, and choose the agent.
    Setup {
        /// Choose the agent again even if the current one works.
        #[arg(long)]
        agent: bool,
    },
    /// Install for everyday use: ~/.local/bin, background daemon at login, shortcuts.
    Install,
    /// Install the notch (the small status island under the top bar).
    Notch,
    /// Undo `glide install` (keeps config and models).
    Uninstall,
    /// Drive the screen directly (for testing): glide screen list_windows | screenshot | open_app '{"name":"Files"}' …
    Screen {
        method: String,
        #[arg(default_value = "{}")]
        params: String,
    },
    /// Choose the speaking voice: andrew, ava, neerja, prabhat, next (or an Edge voice id).
    /// Without a name, lists the voices. Switches instantly if the daemon is running.
    Voice { name: Option<String> },
    /// Immersive mode: full-screen camera, grab an app with a pinch, spread your fingers to open it.
    Immersive {
        /// Turn hand control off completely.
        #[arg(long)]
        off: bool,
        /// Off → launcher, launcher → off, desktop mode → launcher (for the hotkey).
        #[arg(long, conflicts_with = "off")]
        toggle: bool,
    },
    /// Pair your Android phone, so it can use this computer's agent.
    Pair,
    /// List paired phones.
    Phones,
    /// Forget a paired phone.
    Unpair { name: String },
    /// Set wake phrases (e.g. `glide wake "hey glide"`), or `glide wake --off`.
    Wake {
        phrases: Vec<String>,
        #[arg(long)]
        off: bool,
    },
    /// Choose the agent: claude, codex, or api (local model / API endpoint).
    Use {
        #[arg(value_parser = ["claude", "codex", "api"])]
        backend: String,
        /// For `api`: endpoint, e.g. http://localhost:11434/v1 (Ollama) or https://openrouter.ai/api/v1
        #[arg(long)]
        url: Option<String>,
        /// For `api`: model name, e.g. qwen3:8b
        #[arg(long)]
        model: Option<String>,
        /// For `api`: env var holding the key, e.g. OPENROUTER_API_KEY
        #[arg(long)]
        key_env: Option<String>,
        /// For `api`: openai (default, any compatible endpoint) or anthropic
        #[arg(long)]
        kind: Option<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let to_file = matches!(&cli.cmd, Cmd::Daemon { log_file: Some(_) });
    if let Cmd::Daemon { log_file: Some(path) } = &cli.cmd {
        log_to(path)?;
    }
    let default_log = if matches!(cli.cmd, Cmd::Daemon { .. }) { "info,iroh=error,noq=error,symphonia=warn,symphonia_core=warn,symphonia_bundle_mp3=warn" } else { "warn" };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_log)),
        )
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(!to_file)
        .init();
    if matches!(cli.cmd, Cmd::Daemon { .. }) {
        // Started at login, the daemon gets a bare PATH: add where agents usually live.
        // (Still one thread here, so changing the environment is safe.)
        let extra = glide_backends::user_program_dirs(&paths::home());
        std::env::set_var("PATH", glide_backends::extended_path(&std::env::var_os("PATH").unwrap_or_default(), &extra));
    }
    let tokio = tokio::runtime::Runtime::new()?;
    // On macOS and Windows the tray and shortcuts own the main thread; the daemon runs beside.
    #[cfg(any(target_os = "macos", windows))]
    if matches!(cli.cmd, Cmd::Daemon { .. }) {
        return desktop_daemon(tokio);
    }
    tokio.block_on(run(cli))
}

/// Sends this process's stderr (logs and activity) to the end of `path`.
fn log_to(path: &std::path::Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let f = std::fs::OpenOptions::new().create(true).append(true).open(path).with_context(|| format!("opening {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: both descriptors are open; stderr is replaced atomically.
        anyhow::ensure!(unsafe { libc::dup2(f.as_raw_fd(), 2) } == 2, "could not log to {}", path.display());
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
        // Rust looks the handle up on every write, so eprintln! and println! follow it.
        let h = windows::Win32::Foundation::HANDLE(f.into_raw_handle());
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, h).context("logging")?;
            SetStdHandle(STD_OUTPUT_HANDLE, h).context("logging")?;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
fn desktop_daemon(tokio: tokio::runtime::Runtime) -> Result<()> {
    let cfg = Config::load()?;
    let (talk, stop) = tray::shortcuts(&cfg);
    let (act_tx, act_rx) = tokio::sync::mpsc::unbounded_channel();
    let spawner = tokio.handle().clone();
    let start = move |handle: glide_tray::Handle| {
        spawner.spawn(async move {
            if let Err(e) = daemon(Some(tray::Link { handle: handle.clone(), actions: act_rx })).await {
                eprintln!("Error: {e:#}");
            }
            handle.quit();
        });
    };
    // The runtime lives as long as the event loop, which holds this closure.
    let on_action = move |a| {
        let _ = &tokio;
        let _ = act_tx.send(a);
    };
    match glide_tray::run(&talk, &stop, start, on_action) {
        Ok(never) => match never {},
        Err(e) => bail!(e),
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Daemon { .. } => daemon(None).await,
        Cmd::Say { no_voice, local, text } => say(text.join(" "), !no_voice, local).await,
        Cmd::Toggle => simple(Request::Toggle).await,
        Cmd::Listen { wav } => listen(wav).await,
        Cmd::Hotkeys { remove } => hotkeys::run(remove).await,
        Cmd::Confirm { answer } => simple(Request::Answer { yes: answer == "yes" }).await,
        Cmd::Stop => simple(Request::Stop).await,
        Cmd::Status => simple(Request::Status).await,
        Cmd::Setup { agent } => setup::run(agent).await,
        Cmd::Voice { name } => voice_cmd(name).await,
        Cmd::Immersive { off, toggle } => {
            use glide_core::immersive::Action;
            immersive_cmd(if off { Action::Off } else if toggle { Action::Toggle } else { Action::Show }).await
        }
        Cmd::Screen { method, params } => {
            let params: serde_json::Value = serde_json::from_str(&params).context("params must be JSON")?;
            let Some(stream) = connect().await else { bail!("glide daemon is not running") };
            let (r, mut w) = tokio::io::split(stream);
            write_json(&mut w, &Request::Screen { method, params }).await?;
            let mut line = String::new();
            BufReader::new(r).read_line(&mut line).await?;
            println!("{}", line.trim());
            Ok(())
        }
        Cmd::Pair => pair::pair().await,
        Cmd::Phones => pair::phones().await,
        Cmd::Unpair { name } => pair::unpair(name).await,
        Cmd::Install => install::install().await,
        Cmd::Notch => install::install_notch().await,
        Cmd::Uninstall => install::uninstall().await,
        Cmd::Wake { phrases, off } => {
            let mut cfg = Config::load()?;
            if off {
                cfg.voice.wake_words.clear();
                cfg.save()?;
                println!("✓ wake word off. Restart `glide daemon` to apply.");
            } else if phrases.is_empty() {
                match cfg.voice.wake_words.is_empty() {
                    true => println!("wake word is off. Set one: glide wake \"hey glide\""),
                    false => println!("wake words: {}", cfg.voice.wake_words.join(", ")),
                }
            } else {
                if phrases.iter().any(|p| p.chars().filter(|c| c.is_alphabetic()).count() < 5) {
                    bail!("that phrase is too short: it would go off by accident. Try \"hey glide\".");
                }
                cfg.voice.wake_words = phrases;
                cfg.save()?;
                println!("✓ wake words: {}. Restart `glide daemon` to apply.", cfg.voice.wake_words.join(", "));
            }
            Ok(())
        }
        Cmd::Use { backend, url, model, key_env, kind } => {
            let mut cfg = Config::load()?;
            cfg.backend.active = backend.clone();
            if let Some(u) = url { cfg.backend.api.base_url = u; }
            if let Some(m) = model { cfg.backend.api.model = m; }
            if let Some(k) = key_env { cfg.backend.api.api_key_env = k; }
            if let Some(k) = kind { cfg.backend.api.kind = k; }
            cfg.save()?;
            println!("✓ Glide will use {backend}. Restart `glide daemon` to switch.");
            Ok(())
        }
    }
}

// ---------- host side ----------

/// `tray`: the tray and shortcuts, on macOS and Windows.
async fn daemon(tray: Option<tray::Link>) -> Result<()> {
    let mut listener = local::Listener::bind().await?;
    let cfg = Config::load()?;
    let rt = build_runtime(&cfg, true, true).await?;
    // macOS and Windows: if `glide setup` hasn't fetched the speech model yet (a Homebrew
    // install, say), fetch it now and show that in the menu.
    #[cfg(any(target_os = "macos", windows))]
    if let Some(handle) = tray.as_ref().map(|t| t.handle.clone()) {
        if !setup::models_ready(&cfg) {
            let cfg = cfg.clone();
            tokio::spawn(async move {
                use glide_tray::State;
                handle.set(State::Busy("Downloading the speech model (480 MB)…".into()));
                tracing::info!("speech model missing: downloading it");
                match setup::ensure_models(&cfg).await {
                    Ok(()) => {
                        tracing::info!("speech model ready");
                        handle.set(State::Idle);
                    }
                    Err(e) => {
                        tracing::warn!("speech model download failed: {e:#}");
                        handle.set(State::Busy("Speech model download failed: run glide setup".into()));
                    }
                }
            });
        }
    }
    let quit = tray.map(|t| t.start(&rt));
    eprintln!("glide daemon ready · backend: {} · socket: {}", rt.backend_name(), local::address());
    // macOS: ask for Accessibility and Screen Recording now (the system shows its prompts once).
    let missing = tokio::task::spawn_blocking(glide_core::desktop::missing_permissions).await.unwrap_or_default();
    for (name, how) in &missing {
        tracing::warn!("{name} isn't allowed yet. {how}");
    }
    let _ = MISSING.set(missing);
    // Always-on listening is for Linux only; elsewhere the shortcut starts listening.
    let _wake = if cfg.voice.wake_words.is_empty() || !cfg!(target_os = "linux") {
        None
    } else {
        let setup = glide_core::wake::WakeSetup {
            vad_model: glide_core::paths::vad_model(),
            context_wav: cfg.stt_model_dir().join("test_wavs/0.wav"),
            phrases: cfg.voice.wake_words.clone(),
            sensitivity: cfg.voice.wake_sensitivity,
        };
        match glide_core::wake::start(setup, &rt) {
            Ok(h) => {
                eprintln!("wake word on: say \"{}\"", cfg.voice.wake_words.join("\" or \""));
                Some(h)
            }
            Err(e) => {
                eprintln!("wake word off: {e:#} (run `glide setup`)");
                None
            }
        }
    };

    let phones = match Phones::start(&cfg, &rt).await {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("phone link off: {e:#}");
            None
        }
    };

    // Show activity in the daemon's own terminal too.
    let mut log_rx = rt.subscribe();
    tokio::spawn(async move {
        let mut p = Printer::default();
        loop {
            match log_rx.recv().await {
                Ok(ev) => p.print(&ev),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    // Quit from the tray menu; without a tray, never.
    let quit = async move {
        match quit {
            Some(rx) => drop(rx.await),
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(quit);
    loop {
        tokio::select! {
            _ = terminated() => break,
            _ = &mut quit => break,
            conn = listener.accept() => {
                let stream = conn?;
                let (rt, phones) = (rt.clone(), phones.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve(stream, rt, phones).await {
                        tracing::debug!("client: {e:#}");
                    }
                });
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    drop(listener);
    let _ = std::fs::remove_file(paths::runtime_dir().join(format!("glide-mcp-{}.json", std::process::id())));
    Ok(())
}

async fn serve(stream: local::Stream, rt: Arc<Runtime>, phones: Option<Arc<Phones>>) -> Result<()> {
    let (r, mut w) = tokio::io::split(stream);
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let req: Request = serde_json::from_str(line.trim()).context("bad request")?;
    match req {
        Request::Say { text } => {
            let mut rx = rt.subscribe();
            let turn = rt.submit(text);
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.turn() == turn || is_prompt(&ev) => {
                        write_json(&mut w, &ev).await?;
                        if matches!(ev, UiEvent::TurnEnded { .. }) {
                            break;
                        }
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
        }
        Request::Pair => {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let (yes, answer) = tokio::sync::oneshot::channel();
            match phones {
                Some(p) => {
                    tokio::spawn(async move { p.pair(tx, answer).await });
                }
                None => {
                    let _ = tx.send(PairEvent::Failed { message: "The phone link could not start. See `journalctl --user -u glide`.".into() });
                }
            }
            let mut yes = Some(yes);
            let mut buf = String::new();
            loop {
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Some(ev) => write_json(&mut w, &ev).await?,
                        None => break,
                    },
                    // Leaving (0 bytes) drops `rx`, which ends the pairing.
                    n = reader.read_line(&mut buf) => {
                        if n? == 0 { break; }
                        if let (Ok(a), Some(yes)) = (serde_json::from_str::<ipc::PairAnswer>(buf.trim()), yes.take()) {
                            let _ = yes.send(a.yes);
                        }
                        buf.clear();
                    }
                }
            }
        }
        Request::Phones => {
            let phones = phones.map(|p| p.list()).unwrap_or_default();
            write_json(&mut w, &Reply::Phones { phones }).await?;
        }
        Request::Unpair { name } => {
            let n = phones.map_or(Ok(0), |p| p.unpair(&name))?;
            write_json(&mut w, &if n > 0 { Reply::Ok } else { Reply::Nothing }).await?;
        }
        Request::Stop => {
            rt.stop();
            write_json(&mut w, &Reply::Ok).await?;
        }
        Request::Status => {
            let reply = Reply::Status {
                busy: rt.is_busy(),
                listening: rt.is_listening(),
                backend: rt.backend_name().into(),
                voice: rt.voice_name(),
                missing: MISSING.get().map(|m| m.iter().map(|(n, how)| format!("{n}: {how}")).collect()).unwrap_or_default(),
            };
            write_json(&mut w, &reply).await?;
        }
        Request::Toggle => {
            rt.toggle();
            write_json(&mut w, &Reply::Ok).await?;
        }
        Request::Answer { yes } => {
            let reply = if rt.answer(yes) { Reply::Ok } else { Reply::Nothing };
            write_json(&mut w, &reply).await?;
        }
        Request::Immersive { action } => {
            let sites = Config::load().unwrap_or_default().immersive.site_tuples();
            let rt2 = rt.clone();
            // Opening can take a moment (first run downloads the hand model): reply right away.
            tokio::spawn(async move {
                if let Err(e) = rt2.immersive(action, &sites).await {
                    tracing::warn!("immersive: {e:#}");
                    rt2.show_notice(&format!("Immersive mode: {e}"));
                }
            });
            write_json(&mut w, &Reply::Ok).await?;
        }
        Request::Voice { name } => {
            let current = rt.voice_name();
            let id = if name == "next" {
                let i = glide_voice::VOICES.iter().position(|(k, _, _)| *k == current).map_or(0, |i| i + 1);
                Some(glide_voice::VOICES[i % glide_voice::VOICES.len()].1.to_string())
            } else {
                glide_voice::resolve_voice(&name)
            };
            match id {
                Some(id) => {
                    rt.set_voice(&id);
                    if let Ok(mut cfg) = Config::load() {
                        cfg.voice.tts_voice = id;
                        let _ = cfg.save();
                    }
                    write_json(&mut w, &Reply::Ok).await?;
                }
                None => write_json(&mut w, &Reply::Nothing).await?,
            }
        }
        Request::Watch { hands } => {
            let mut rx = rt.subscribe();
            let status = Reply::Status {
                busy: rt.is_busy(),
                listening: rt.is_listening(),
                backend: rt.backend_name().into(),
                voice: rt.voice_name(),
                missing: Vec::new(),
            };
            write_json(&mut w, &status).await?;
            write_json(&mut w, &UiEvent::Voice { name: rt.voice_name() }).await?;
            if let (Some(question), Some(id)) = (rt.pending_question(), rt.pending_id()) {
                write_json(&mut w, &UiEvent::ConfirmRequest { id, question }).await?;
            }
            // Screen requests share this connection with the event stream.
            let (rpc_tx, mut rpc_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let conn = hands.then(|| rt.shell().attach(rpc_tx));
            let result: Result<()> = async {
                let mut buf = String::new();
                loop {
                    tokio::select! {
                        ev = rx.recv() => match ev {
                            Ok(ev) => write_json(&mut w, &ev).await?, // errors when the client leaves
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => break,
                        },
                        Some(req) = rpc_rx.recv() => {
                            w.write_all(format!("{req}\n").as_bytes()).await?;
                        }
                        n = reader.read_line(&mut buf) => {
                            if n? == 0 {
                                break;
                            }
                            if let Ok(msg) = serde_json::from_str::<serde_json::Value>(buf.trim()) {
                                if msg["cmd"] == "rpc_result" {
                                    rt.shell().resolve(&msg);
                                }
                            }
                            buf.clear();
                        }
                    }
                }
                Ok(())
            }
            .await;
            if let Some(id) = conn {
                rt.shell().detach(id);
            }
            result?;
        }
        Request::Screen { method, params } => {
            let r = rt.screen(&method, params).await;
            let v = match r {
                Ok(v) => serde_json::json!({"type": "screen", "result": v}),
                Err(e) => serde_json::json!({"type": "screen", "error": e}),
            };
            write_json(&mut w, &v).await?;
        }
    }
    Ok(())
}

/// Questions for the user are shown wherever the user is watching.
fn is_prompt(ev: &UiEvent) -> bool {
    matches!(ev, UiEvent::ConfirmRequest { .. } | UiEvent::ConfirmResolved { .. })
}

async fn write_json(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) -> Result<()> {
    let mut s = serde_json::to_string(v)?;
    s.push('\n');
    w.write_all(s.as_bytes()).await?;
    Ok(())
}

/// The service manager asked the daemon to stop (SIGTERM; never on Windows, where Ctrl+C
/// and ending the process are the ways).
async fn terminated() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        term.recv().await;
        return;
    }
    std::future::pending::<()>().await
}

// ---------- client side ----------

async fn connect() -> Option<local::Stream> {
    local::connect().await.ok()
}

async fn say(text: String, voice: bool, local: bool) -> Result<()> {
    if !local {
        if let Some(stream) = connect().await {
            if std::env::var_os("GLIDE_BACKEND").is_some() {
                eprintln!("note: sending to the running daemon; GLIDE_BACKEND is ignored (use --local)");
            }
            return say_via_daemon(stream, text).await;
        }
    }
    let cfg = Config::load()?;
    let rt = build_runtime(&cfg, voice, false).await?;
    let mut rx = rt.subscribe();
    let turn = rt.submit(text);
    let mut p = Printer::default();
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = stdin.next_line() => {
                if let Ok(Some(l)) = line {
                    match l.trim().to_lowercase().as_str() {
                        "y" | "yes" => { rt.answer(true); }
                        "n" | "no" => { rt.answer(false); }
                        _ => {}
                    }
                }
            },
            ev = rx.recv() => match ev {
                Ok(ev) if ev.turn() == turn || is_prompt(&ev) => {
                    p.print(&ev);
                    if matches!(ev, UiEvent::TurnEnded { .. }) { break; }
                }
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            },
            _ = tokio::signal::ctrl_c() => { rt.stop(); return Ok(()); }
        }
    }
    tokio::select! {
        _ = tokio::time::timeout(Duration::from_secs(60), rt.wait_speech_idle()) => {}
        _ = tokio::signal::ctrl_c() => rt.stop(),
    }
    Ok(())
}

async fn say_via_daemon(stream: local::Stream, text: String) -> Result<()> {
    let (r, mut w) = tokio::io::split(stream);
    write_json(&mut w, &Request::Say { text }).await?;
    let mut lines = BufReader::new(r).lines();
    let mut p = Printer::default();
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(l) => {
                    if let Ok(ev) = serde_json::from_str::<UiEvent>(&l) { p.print(&ev); }
                }
                None => break,
            },
            _ = tokio::signal::ctrl_c() => {
                if let Some(s) = connect().await { let _ = send_simple(s, &Request::Stop).await; }
                break;
            }
        }
    }
    Ok(())
}

async fn send_simple(stream: local::Stream, req: &Request) -> Result<Option<Reply>> {
    let (r, mut w) = tokio::io::split(stream);
    write_json(&mut w, req).await?;
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    Ok(serde_json::from_str(line.trim()).ok())
}

async fn voice_cmd(name: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let Some(name) = name else {
        let current = glide_voice::voice_label(&cfg.voice.tts_voice);
        for (k, id, desc) in glide_voice::VOICES {
            let mark = if *k == current { "●" } else { " " };
            println!("{mark} {k:<8} {desc:<24} {id}");
        }
        println!("\nSwitch: glide voice ava   (or `glide voice next`)");
        return Ok(());
    };
    if connect().await.is_some() {
        return simple(Request::Voice { name }).await;
    }
    let id = if name == "next" {
        let cur = glide_voice::voice_label(&cfg.voice.tts_voice);
        let i = glide_voice::VOICES.iter().position(|(k, _, _)| *k == cur).map_or(0, |i| i + 1);
        glide_voice::VOICES[i % glide_voice::VOICES.len()].1.to_string()
    } else {
        glide_voice::resolve_voice(&name).with_context(|| format!("unknown voice `{name}` (see `glide voice`)"))?
    };
    cfg.voice.tts_voice = id.clone();
    cfg.save()?;
    println!("✓ voice: {} ({id})", glide_voice::voice_label(&id));
    Ok(())
}

async fn immersive_cmd(action: glide_core::immersive::Action) -> Result<()> {
    if connect().await.is_some() {
        return simple(Request::Immersive { action }).await;
    }
    if action == glide_core::immersive::Action::Off {
        println!("glide daemon is not running");
        return Ok(());
    }
    // No daemon: run immersive mode on its own until the window closes.
    let cfg = Config::load()?;
    let rt = glide_core::build_runtime(&cfg, false, false).await?;
    rt.immersive(glide_core::immersive::Action::Show, &cfg.immersive.site_tuples()).await?;
    println!("Immersive mode is open. Pinch an app to grab it, spread your fingers to open it. Esc to leave.");
    while rt.immersive_on() {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
    Ok(())
}

/// Permissions the daemon found missing at start-up (macOS).
static MISSING: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();

async fn simple(req: Request) -> Result<()> {
    let Some(stream) = connect().await else {
        println!("glide daemon is not running (start it with `glide daemon`)");
        return Ok(());
    };
    match send_simple(stream, &req).await? {
        Some(Reply::Phones { .. }) => {}
        Some(Reply::Status { busy, listening, backend, voice, missing }) => {
            let state = if listening { "listening" } else if busy { "busy" } else { "idle" };
            println!("glide daemon running · backend: {backend} · voice: {voice} · {state}");
            for m in missing {
                println!("✗ {m}");
            }
        }
        Some(Reply::Ok) => match req {
            Request::Stop => println!("stopped"),
            Request::Voice { .. } => println!("✓ voice switched"),
            Request::Immersive { action: glide_core::immersive::Action::Off } => println!("hand control off"),
            Request::Immersive { .. } => println!("✓ immersive mode"),
            Request::Answer { yes } => println!("answered {}", if yes { "yes" } else { "no" }),
            _ => {}
        },
        Some(Reply::Nothing) if matches!(req, Request::Voice { .. }) => println!("unknown voice"),
        Some(Reply::Nothing) => println!("Glide isn't asking anything right now"),
        None => println!("no reply from daemon"),
    }
    Ok(())
}

// ---------- one-shot listen ----------

fn read_wav16k(path: &Path) -> Result<Vec<f32>> {
    let w = sherpa_onnx::Wave::read(&path.display().to_string())
        .with_context(|| format!("could not read {}", path.display()))?;
    if w.sample_rate() != 16_000 {
        bail!("{} must be 16 kHz mono (got {} Hz)", path.display(), w.sample_rate());
    }
    Ok(w.samples().to_vec())
}

async fn listen(wav: Option<std::path::PathBuf>) -> Result<()> {
    if wav.is_none() && connect().await.is_some() {
        return simple(Request::Toggle).await;
    }
    let samples = match &wav {
        Some(path) => Some(read_wav16k(path)?),
        None => None,
    };
    let cfg = Config::load()?;
    let rt = build_runtime(&cfg, true, true).await?;
    let mut rx = rt.subscribe();
    let mut p = Printer::default();
    eprintln!("loading speech model…");
    match samples {
        Some(s) => rt.hear(s),
        None => rt.toggle(),
    }
    let mut turn = None;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    p.print(&ev);
                    match &ev {
                        UiEvent::TurnStarted { turn: t, .. } => turn = Some(*t),
                        UiEvent::TurnEnded { turn: t, .. } if Some(*t) == turn => break,
                        UiEvent::Notice { .. } if turn.is_none() => break,
                        _ => {}
                    }
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            },
            _ = tokio::signal::ctrl_c() => { rt.stop(); return Ok(()); }
        }
    }
    tokio::select! {
        _ = tokio::time::timeout(Duration::from_secs(60), rt.wait_speech_idle()) => {}
        _ = tokio::signal::ctrl_c() => rt.stop(),
    }
    Ok(())
}
