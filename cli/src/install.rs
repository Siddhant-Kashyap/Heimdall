//! `glide install`: binary in ~/.local/bin, daemon as a systemd user service
//! (starts at login, restarts on crash), shortcuts pointing at the installed binary.

use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::hotkeys;

const UNIT: &str = "glide.service";

fn bin_path() -> PathBuf {
    glide_core::paths::home().join(".local/bin/glide")
}

fn unit_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| glide_core::paths::home().join(".config")).join("systemd/user").join(UNIT)
}

fn unit_text(bin: &str) -> String {
    format!(
        "[Unit]\n\
         Description=Glide voice assistant\n\
         After=graphical-session.target pipewire.service\n\
         PartOf=graphical-session.target\n\n\
         [Service]\n\
         ExecStart={bin} daemon\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         # The agent CLIs (claude, codex) live in the user's PATH.\n\
         Environment=PATH=%h/.local/bin:%h/.cargo/bin:%h/.npm-global/bin:%h/.bun/bin:/usr/local/bin:/usr/bin:/bin\n\n\
         [Install]\n\
         WantedBy=graphical-session.target\n"
    )
}

async fn systemctl(args: &[&str]) -> Result<()> {
    let st = tokio::process::Command::new("systemctl").arg("--user").args(args).status().await?;
    anyhow::ensure!(st.success(), "systemctl --user {} failed", args.join(" "));
    Ok(())
}

pub async fn install() -> Result<()> {
    let exe = std::env::current_exe().context("locating the glide binary")?;
    let bin = bin_path();
    std::fs::create_dir_all(bin.parent().unwrap())?;
    if exe != bin {
        // Copy to a temp name and rename, so a running daemon's binary is never half-written.
        let tmp = bin.with_extension("new");
        std::fs::copy(&exe, &tmp).with_context(|| format!("copying to {}", tmp.display()))?;
        std::fs::rename(&tmp, &bin)?;
    }
    println!("✓ installed {}", bin.display());

    let unit = unit_path();
    std::fs::create_dir_all(unit.parent().unwrap())?;
    std::fs::write(&unit, unit_text(&bin.display().to_string()))?;
    systemctl(&["daemon-reload"]).await?;
    systemctl(&["enable", UNIT]).await?;
    systemctl(&["restart", UNIT]).await?;
    println!("✓ daemon runs in the background and starts at login  (logs: journalctl --user -u glide -f)");

    hotkeys::install(false, &bin.display().to_string()).await?;
    install_notch().await?;
    Ok(())
}

const EXT_UUID: &str = "glide@glide.local";
const EXT_FILES: &[(&str, &str)] = &[
    ("metadata.json", include_str!("../../gnome-extension/glide@glide.local/metadata.json")),
    ("extension.js", include_str!("../../gnome-extension/glide@glide.local/extension.js")),
    ("stylesheet.css", include_str!("../../gnome-extension/glide@glide.local/stylesheet.css")),
    ("desk.js", include_str!("../../gnome-extension/glide@glide.local/desk.js")),
];

fn ext_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| glide_core::paths::home().join(".local/share")).join("gnome-shell/extensions").join(EXT_UUID)
}

/// The notch UI: a GNOME Shell extension. Enabled by adding it to the user's list
/// (read-modify-write, never replacing other entries).
pub async fn install_notch() -> Result<()> {
    let dir = ext_dir();
    if dir.is_symlink() {
        println!("✓ notch (developer link at {})", dir.display());
    } else {
        std::fs::create_dir_all(&dir)?;
        for (name, body) in EXT_FILES {
            std::fs::write(dir.join(name), body)?;
        }
        println!("✓ notch installed");
    }
    let out = tokio::process::Command::new("gsettings").args(["get", "org.gnome.shell", "enabled-extensions"]).output().await?;
    let mut list = crate::hotkeys::parse_list(String::from_utf8_lossy(&out.stdout).trim());
    if !list.iter().any(|u| u == EXT_UUID) {
        list.push(EXT_UUID.to_string());
        let st = tokio::process::Command::new("gsettings")
            .args(["set", "org.gnome.shell", "enabled-extensions", &crate::hotkeys::format_list(&list)])
            .status()
            .await?;
        anyhow::ensure!(st.success(), "could not enable the notch extension");
    }
    // A running GNOME Shell on Wayland only discovers new extensions at login.
    let st = tokio::process::Command::new("gnome-extensions").args(["enable", EXT_UUID]).output().await;
    if !matches!(st, Ok(o) if o.status.success()) {
        println!("  → log out and back in once to see the notch");
    }
    Ok(())
}

pub async fn uninstall() -> Result<()> {
    let _ = systemctl(&["disable", "--now", UNIT]).await;
    let _ = std::fs::remove_file(unit_path());
    let _ = systemctl(&["daemon-reload"]).await;
    println!("✓ background daemon removed");
    hotkeys::install(true, "").await?;
    let dir = ext_dir();
    if !dir.is_symlink() && dir.exists() {
        std::fs::remove_dir_all(&dir)?;
        println!("✓ removed the notch");
    }
    let bin = bin_path();
    if bin.exists() {
        std::fs::remove_file(&bin)?;
        println!("✓ removed {}", bin.display());
    }
    println!("Your config and models are kept in ~/.config/glide and ~/.local/share/glide.");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn unit_runs_daemon() {
        let u = super::unit_text("/home/x/.local/bin/glide");
        assert!(u.contains("ExecStart=/home/x/.local/bin/glide daemon"));
        assert!(u.contains("Restart=on-failure"));
    }
}
