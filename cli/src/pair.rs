//! `glide pair`, `glide phones` and `glide unpair`: talk to the running Glide.

use std::io::Write;

use anyhow::{bail, Result};
use glide_core::phone::PairEvent;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::ipc::{PairAnswer, Reply, Request};
use crate::{connect, write_json};

const NOT_RUNNING: &str = "Glide isn't running. Start it with: systemctl --user start glide";
/// Glide Remote, the web app that controls this computer from any phone or browser.
const REMOTE_URL: &str = "https://siddhant-kashyap.github.io/Heimdall/remote/";

pub async fn pair() -> Result<()> {
    let Some(stream) = connect().await else { bail!(NOT_RUNNING) };
    let (r, mut w) = tokio::io::split(stream);
    write_json(&mut w, &Request::Pair).await?;
    println!("Getting a code…");
    let mut lines = BufReader::new(r).lines();
    let mut keys = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(ev) = serde_json::from_str::<PairEvent>(&line) else {
            bail!("The running Glide is older than this command. Run: systemctl --user restart glide")
        };
        match ev {
            PairEvent::Code { words } => println!(
                "\nType these four words into Glide on your phone (choose My laptop),\nor into Glide Remote ({REMOTE_URL}):\n\n    {words}\n\nThe code works once, for 5 minutes. Waiting…"
            ),
            PairEvent::Asking { name } => {
                print!("\nPair with \"{name}\"? It will be able to use this computer's agent. [y/N] ");
                std::io::stdout().flush()?;
                // The phone may give up while we wait for a key.
                tokio::select! {
                    k = keys.next_line() => {
                        let yes = matches!(k?.unwrap_or_default().trim().to_lowercase().as_str(), "y" | "yes");
                        write_json(&mut w, &PairAnswer { yes }).await?;
                    }
                    l = lines.next_line() => {
                        if let Some(PairEvent::Failed { message }) = l?.and_then(|l| serde_json::from_str(&l).ok()) {
                            println!();
                            bail!("{message}");
                        }
                    }
                }
            }
            PairEvent::Paired { name } => {
                println!("✓ Paired with {name}. Keep this computer on and awake to use it from there.");
                // The key reader would hold the process open.
                std::process::exit(0);
            }
            PairEvent::Failed { message } => bail!("{message}"),
        }
    }
    bail!("Glide stopped before pairing finished.")
}

async fn request(r: Request) -> Result<Reply> {
    let Some(stream) = connect().await else { bail!(NOT_RUNNING) };
    let (rd, mut w) = tokio::io::split(stream);
    write_json(&mut w, &r).await?;
    let mut line = String::new();
    BufReader::new(rd).read_line(&mut line).await?;
    serde_json::from_str(&line).map_err(|_| anyhow::anyhow!("no answer from the running Glide; restart it with: systemctl --user restart glide"))
}

pub async fn phones() -> Result<()> {
    if let Reply::Phones { phones } = request(Request::Phones).await? {
        if phones.is_empty() {
            println!("No phones are paired. Pair one with: glide pair");
        }
        for p in phones {
            println!("{}", p.name);
        }
    }
    Ok(())
}

pub async fn unpair(name: String) -> Result<()> {
    match request(Request::Unpair { name: name.clone() }).await? {
        Reply::Ok => println!("✓ {name} can no longer connect."),
        _ => bail!("No paired phone is called \"{name}\". See: glide phones"),
    }
    Ok(())
}
