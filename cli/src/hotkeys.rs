//! GNOME custom keyboard shortcuts that run `glide toggle` / `glide stop`. On macOS and
//! Windows the daemon owns its shortcuts (see the tray).
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use anyhow::{bail, Context, Result};
use glide_core::Config;

const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const KEY: &str = "custom-keybindings";
const BASE: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings";

pub async fn run(remove: bool) -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = remove;
        let (talk, stop) = crate::tray::shortcuts(&Config::load()?);
        println!(
            "Glide's shortcuts are built in: {} to talk, {} to stop.",
            glide_tray::shortcut_label(&talk),
            glide_tray::shortcut_label(&stop)
        );
        println!("Change them with `shortcut` and `stop_shortcut` under [voice] in {}.", glide_core::paths::config_file().display());
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().context("locating the glide binary")?;
        install(remove, &exe.display().to_string()).await
    }
}

/// Points the shortcuts at `exe` (or removes them).
pub async fn install(remove: bool, exe: &str) -> Result<()> {
    let cfg = Config::load()?;
    let entries = [
        ("glide-toggle", "Glide: talk", format!("{exe} toggle"), cfg.voice.hotkey.clone()),
        ("glide-stop", "Glide: stop", format!("{exe} stop"), cfg.voice.stop_hotkey.clone()),
        ("glide-immersive", "Glide: immersive mode", format!("{exe} immersive --toggle"), cfg.immersive.hotkey.clone()),
    ];
    let mut list = parse_list(&gsettings(&["get", SCHEMA, KEY]).await?);
    for (id, name, command, binding) in &entries {
        let path = format!("{BASE}/{id}/");
        list.retain(|p| p != &path);
        if remove {
            continue;
        }
        list.push(path.clone());
        let rel = format!("{SCHEMA}.custom-keybinding:{path}");
        gsettings(&["set", &rel, "name", name]).await?;
        gsettings(&["set", &rel, "command", command]).await?;
        gsettings(&["set", &rel, "binding", binding]).await?;
        println!("✓ {binding}  →  {name}");
    }
    gsettings(&["set", SCHEMA, KEY, &format_list(&list)]).await?;
    if remove {
        println!("✓ removed Glide shortcuts");
    } else {
        println!("Shortcuts run `glide toggle` / `glide stop`, which need `glide daemon` running.");
    }
    Ok(())
}

async fn gsettings(args: &[&str]) -> Result<String> {
    let out = tokio::process::Command::new("gsettings")
        .args(args)
        .output()
        .await
        .context("gsettings not found (GNOME only)")?;
    if !out.status.success() {
        bail!("gsettings {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Parses GVariant `['/a/', '/b/']` or `@as []`.
pub(crate) fn parse_list(s: &str) -> Vec<String> {
    s.trim_start_matches("@as")
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|p| p.trim().trim_matches('\'').to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

pub(crate) fn format_list(list: &[String]) -> String {
    let items: Vec<String> = list.iter().map(|p| format!("'{p}'")).collect();
    format!("[{}]", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gvariant_lists() {
        assert!(parse_list("@as []").is_empty());
        let l = parse_list("['/a/b/', '/c/']");
        assert_eq!(l, vec!["/a/b/", "/c/"]);
        assert_eq!(format_list(&l), "['/a/b/', '/c/']");
        assert_eq!(format_list(&[]), "[]");
    }
}
