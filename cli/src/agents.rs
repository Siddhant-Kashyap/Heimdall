//! The agent part of `glide setup`: finds Claude Code, Codex and Ollama, and when the chosen
//! agent isn't there, offers to install one, to use an API key (kept in the keychain) or to
//! download a model that runs on this computer. Nothing is installed without a yes, and the
//! exact command is shown first.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::Result;
use glide_core::Config;

/// A local model that handles tools well and fits a laptop with 16 GB.
const LOCAL_MODEL: &str = "qwen3:8b";
const OLLAMA_URL: &str = "http://localhost:11434/v1";

pub struct Found {
    pub claude: Option<String>,
    pub codex: Option<String>,
    pub ollama: bool,
}

async fn version(bin: &str) -> Option<String> {
    let out = tokio::process::Command::new(glide_backends::find_program(bin)).arg("--version").output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub async fn find(cfg: &Config) -> Found {
    Found {
        claude: version(&cfg.backend.claude.bin).await,
        codex: version(&cfg.backend.codex.bin).await,
        ollama: which_ok("ollama"),
    }
}

fn which_ok(bin: &str) -> bool {
    glide_backends::find_program(bin).is_absolute()
}

/// Whether the agent in the config can run as things are.
pub fn ready(cfg: &Config, f: &Found) -> bool {
    match cfg.backend.active.as_str() {
        "claude" => f.claude.is_some(),
        "codex" => f.codex.is_some(),
        "api" => {
            let a = &cfg.backend.api;
            if a.base_url.contains("localhost") || a.base_url.contains("127.0.0.1") {
                !a.base_url.contains(":11434") || f.ollama
            } else if a.api_key_env.is_empty() {
                glide_core::secrets::api_key(&a.base_url).is_some()
            } else {
                std::env::var_os(&a.api_key_env).is_some()
            }
        }
        _ => false,
    }
}

pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn ask(question: &str) -> String {
    print!("{question} ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

fn yes(question: &str, default_yes: bool) -> bool {
    let a = ask(&format!("{question} {}", if default_yes { "[Y/n]" } else { "[y/N]" })).to_lowercase();
    if a.is_empty() {
        default_yes
    } else {
        a.starts_with('y')
    }
}

/// Runs a shell command line the user has seen and agreed to.
async fn run_shown(line: &str) -> Result<bool> {
    println!("  $ {line}");
    #[cfg(windows)]
    let st = tokio::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", line]).status().await?;
    #[cfg(not(windows))]
    let st = tokio::process::Command::new("sh").args(["-c", line]).status().await?;
    Ok(st.success())
}

/// Asks before running an installer, then runs it.
async fn offer_install(what: &str, line: &str) -> Result<bool> {
    println!("\n{what} isn't installed. This installs it:\n  {line}");
    if !yes("Run it now?", false) {
        println!("  Skipped. Run it yourself, then `glide setup` again.");
        return Ok(false);
    }
    let ok = run_shown(line).await?;
    if !ok {
        println!("  ✗ the installer failed; see its messages above");
    }
    Ok(ok)
}

fn claude_installer() -> &'static str {
    if cfg!(windows) {
        "irm https://claude.ai/install.ps1 | iex"
    } else {
        "curl -fsSL https://claude.ai/install.sh | bash"
    }
}

fn codex_installer() -> Option<&'static str> {
    if which_ok("npm") {
        Some("npm install -g @openai/codex")
    } else if cfg!(target_os = "macos") && which_ok("brew") {
        Some("brew install codex")
    } else {
        None
    }
}

fn ollama_installer() -> Option<&'static str> {
    if cfg!(windows) {
        Some("winget install --id Ollama.Ollama -e")
    } else if cfg!(target_os = "macos") {
        which_ok("brew").then_some("brew install ollama")
    } else {
        Some("curl -fsSL https://ollama.com/install.sh | sh")
    }
}

/// Lets the user pick (and if needed install or configure) the agent. Saves the config.
pub async fn choose(cfg: &mut Config, f: &Found) -> Result<()> {
    let mark = |ok: bool| if ok { "installed" } else { "not installed" };
    println!("\nWhich agent should do the work?");
    println!("  1) Claude Code   — with a Claude subscription or Anthropic account ({})", mark(f.claude.is_some()));
    println!("  2) Codex         — with a ChatGPT plan or OpenAI account ({})", mark(f.codex.is_some()));
    println!("  3) An online model with an API key (Anthropic, OpenAI, OpenRouter or another service)");
    println!("  4) A model on this computer — free and private, needs a fast computer and ~5 GB ({})", if f.ollama { "Ollama installed" } else { "installs Ollama" });
    let keep = format!("keep {}", cfg.backend.active);
    let choice = ask(&format!("Choose 1-4 (Enter: {keep}):"));
    match choice.as_str() {
        "1" => {
            if f.claude.is_none() && !offer_install("Claude Code", claude_installer()).await? {
                return Ok(());
            }
            cfg.backend.active = "claude".into();
            cfg.save()?;
            println!("✓ Glide will use Claude Code. If you haven't yet, run `claude` once in a terminal to sign in.");
        }
        "2" => {
            if f.codex.is_none() {
                let Some(line) = codex_installer() else {
                    println!("Codex installs with npm. Install Node.js from https://nodejs.org, then run `glide setup` again.");
                    return Ok(());
                };
                if !offer_install("Codex", line).await? {
                    return Ok(());
                }
            }
            cfg.backend.active = "codex".into();
            cfg.save()?;
            println!("✓ Glide will use Codex. If you haven't yet, run `codex` once in a terminal to sign in.");
        }
        "3" => api_key(cfg)?,
        "4" => local(cfg, f).await?,
        _ => println!("✓ keeping {}", cfg.backend.active),
    }
    Ok(())
}

fn api_key(cfg: &mut Config) -> Result<()> {
    println!("\nWhich service?");
    println!("  1) Anthropic   2) OpenAI   3) OpenRouter   4) another (OpenAI-compatible)");
    let (kind, url, model_hint) = match ask("Choose 1-4:").as_str() {
        "1" => ("anthropic", "https://api.anthropic.com".to_string(), Some("claude-sonnet-5-6")),
        "2" => ("openai", "https://api.openai.com/v1".to_string(), None),
        "3" => ("openai", "https://openrouter.ai/api/v1".to_string(), None),
        "4" => {
            let u = ask("Its API address (like https://example.com/v1):");
            if !u.starts_with("http") {
                println!("  That doesn't look like an address. Nothing changed.");
                return Ok(());
            }
            ("openai", u, None)
        }
        _ => {
            println!("  Nothing changed.");
            return Ok(());
        }
    };
    let model = match model_hint {
        Some(m) => {
            let a = ask(&format!("Model (Enter: {m}):"));
            if a.is_empty() { m.to_string() } else { a }
        }
        None => ask("Model name, as the service writes it:"),
    };
    if model.is_empty() {
        println!("  A model name is needed. Nothing changed.");
        return Ok(());
    }
    let key = rpassword::prompt_password("API key (hidden as you type): ")?;
    if key.trim().is_empty() {
        println!("  No key given. Nothing changed.");
        return Ok(());
    }
    let place = glide_core::secrets::set_api_key(&url, &key)?;
    let a = &mut cfg.backend.api;
    a.kind = kind.into();
    a.base_url = url;
    a.model = model.clone();
    a.api_key_env = String::new();
    cfg.backend.active = "api".into();
    cfg.save()?;
    println!("✓ key saved in {place}");
    println!("✓ Glide will use {model}");
    Ok(())
}

async fn local(cfg: &mut Config, f: &Found) -> Result<()> {
    if !f.ollama {
        let Some(line) = ollama_installer() else {
            println!("Download Ollama from https://ollama.com/download, open it once, then run `glide setup` again.");
            return Ok(());
        };
        if !offer_install("Ollama (runs models on this computer)", line).await? {
            return Ok(());
        }
    }
    println!("\nThe model {LOCAL_MODEL} is about 5 GB.");
    if yes("Download it now?", true) && !run_shown(&format!("ollama pull {LOCAL_MODEL}")).await? {
        println!("  ✗ the download failed. Is Ollama running? Open it, then run `glide setup` again.");
        return Ok(());
    }
    let a = &mut cfg.backend.api;
    a.kind = "openai".into();
    a.base_url = OLLAMA_URL.into();
    a.model = LOCAL_MODEL.into();
    a.api_key_env = String::new();
    cfg.backend.active = "api".into();
    cfg.save()?;
    println!("✓ Glide will use {LOCAL_MODEL} on this computer");
    Ok(())
}
