mod ipc;
mod print;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use glide_core::{build_runtime, paths, Config, Runtime, UiEvent};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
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
    Daemon,
    /// Send a command as text (uses the daemon if running, otherwise runs once).
    Say {
        /// Do not speak the reply (only when running without the daemon).
        #[arg(long)]
        no_voice: bool,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Stop what Glide is doing and saying.
    Stop,
    /// Show whether Glide is running and busy.
    Status,
    /// Install the speech engine and write a default config.
    Setup,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let default_log = if matches!(cli.cmd, Cmd::Daemon) { "info" } else { "warn" };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_log)),
        )
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    match cli.cmd {
        Cmd::Daemon => daemon().await,
        Cmd::Say { no_voice, text } => say(text.join(" "), !no_voice).await,
        Cmd::Stop => simple(Request::Stop).await,
        Cmd::Status => simple(Request::Status).await,
        Cmd::Setup => setup().await,
    }
}

// ---------- host side ----------

async fn daemon() -> Result<()> {
    let sock = paths::socket_path();
    if UnixStream::connect(&sock).await.is_ok() {
        bail!("glide daemon is already running ({})", sock.display());
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))?;
    set_private(&sock);
    let cfg = Config::load()?;
    let rt = build_runtime(&cfg, true)?;
    eprintln!("glide daemon ready · backend: {} · socket: {}", rt.backend_name(), sock.display());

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

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            _ = term.recv() => break,
            conn = listener.accept() => {
                let (stream, _) = conn?;
                let rt = rt.clone();
                tokio::spawn(async move {
                    if let Err(e) = serve(stream, rt).await {
                        tracing::debug!("client: {e:#}");
                    }
                });
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    let _ = std::fs::remove_file(&sock);
    Ok(())
}

async fn serve(stream: UnixStream, rt: Arc<Runtime>) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    let req: Request = serde_json::from_str(line.trim()).context("bad request")?;
    match req {
        Request::Say { text } => {
            let mut rx = rt.subscribe();
            let turn = rt.submit(text);
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.turn() == turn => {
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
        Request::Stop => {
            rt.stop();
            write_json(&mut w, &Reply::Ok).await?;
        }
        Request::Status => {
            let reply = Reply::Status { busy: rt.is_busy(), backend: rt.backend_name().into() };
            write_json(&mut w, &reply).await?;
        }
    }
    Ok(())
}

async fn write_json(w: &mut (impl AsyncWriteExt + Unpin), v: &impl serde::Serialize) -> Result<()> {
    let mut s = serde_json::to_string(v)?;
    s.push('\n');
    w.write_all(s.as_bytes()).await?;
    Ok(())
}

fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

// ---------- client side ----------

async fn connect() -> Option<UnixStream> {
    UnixStream::connect(paths::socket_path()).await.ok()
}

async fn say(text: String, voice: bool) -> Result<()> {
    if let Some(stream) = connect().await {
        return say_via_daemon(stream, text).await;
    }
    let cfg = Config::load()?;
    let rt = build_runtime(&cfg, voice)?;
    let mut rx = rt.subscribe();
    let turn = rt.submit(text);
    let mut p = Printer::default();
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) if ev.turn() == turn => {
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

async fn say_via_daemon(stream: UnixStream, text: String) -> Result<()> {
    let (r, mut w) = stream.into_split();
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

async fn send_simple(stream: UnixStream, req: &Request) -> Result<Option<Reply>> {
    let (r, mut w) = stream.into_split();
    write_json(&mut w, req).await?;
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    Ok(serde_json::from_str(line.trim()).ok())
}

async fn simple(req: Request) -> Result<()> {
    let Some(stream) = connect().await else {
        println!("glide daemon is not running (start it with `glide daemon`)");
        return Ok(());
    };
    match send_simple(stream, &req).await? {
        Some(Reply::Status { busy, backend }) => {
            println!("glide daemon running · backend: {backend} · {}", if busy { "busy" } else { "idle" })
        }
        Some(Reply::Ok) => println!("stopped"),
        None => println!("no reply from daemon"),
    }
    Ok(())
}

// ---------- setup ----------

async fn setup() -> Result<()> {
    let cfg_file = paths::config_file();
    if !cfg_file.exists() {
        std::fs::create_dir_all(paths::config_dir())?;
        std::fs::write(&cfg_file, Config::default_toml())?;
        println!("✓ wrote default config to {}", cfg_file.display());
    } else {
        println!("✓ config at {}", cfg_file.display());
    }

    let venv = paths::tts_venv();
    if which("uv").is_none() {
        println!("✗ `uv` not found. Install it: curl -LsSf https://astral.sh/uv/install.sh | sh");
    } else {
        if !paths::tts_venv_python().exists() {
            run("uv", &["venv", "-q", &venv.display().to_string()]).await?;
        }
        run("uv", &["pip", "install", "-q", "-p", &venv.display().to_string(), "edge-tts"]).await?;
        println!("✓ speech engine ready in {}", venv.display());
    }

    let cfg = Config::load()?;
    match tokio::process::Command::new(&cfg.backend.claude.bin).arg("--version").output().await {
        Ok(o) if o.status.success() => {
            println!("✓ Claude Code {}", String::from_utf8_lossy(&o.stdout).trim())
        }
        _ => println!("✗ Claude Code not found. Install it, then run `claude` once to log in."),
    }
    println!("\nTry:  glide say \"what time is it?\"");
    Ok(())
}

fn which(bin: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(bin))
        .find(|p| p.is_file())
}

async fn run(bin: &str, args: &[&str]) -> Result<()> {
    let st = tokio::process::Command::new(bin).args(args).status().await?;
    if !st.success() {
        bail!("`{bin} {}` failed", args.join(" "));
    }
    Ok(())
}
