//! `glide install`: the binary in a per-user folder and the daemon started at login (and
//! restarted if it crashes). Linux: a systemd user service, GNOME shortcuts and the notch.
//! macOS: a LaunchAgent. Windows: a Run entry that starts it without a console window.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[cfg(target_os = "linux")]
use crate::hotkeys;

#[cfg(target_os = "linux")]
const UNIT: &str = "glide.service";

fn bin_path() -> PathBuf {
    #[cfg(windows)]
    return dirs::data_local_dir().unwrap_or_else(glide_core::paths::home).join("Programs").join("Glide").join("glide.exe");
    #[cfg(not(windows))]
    glide_core::paths::home().join(".local/bin/glide")
}

/// Copies this binary to [`bin_path`], never leaving a half-written file where a running
/// daemon's binary was.
fn install_binary() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locating the glide binary")?;
    let bin = bin_path();
    std::fs::create_dir_all(bin.parent().expect("bin has a folder"))?;
    if exe != bin {
        // Windows can't replace a running program, but can rename it out of the way.
        #[cfg(windows)]
        {
            let old = bin.with_extension("old.exe");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&bin, &old);
        }
        let tmp = bin.with_extension("new");
        std::fs::copy(&exe, &tmp).with_context(|| format!("copying to {}", tmp.display()))?;
        std::fs::rename(&tmp, &bin)?;
    }
    println!("✓ installed {}", bin.display());
    Ok(bin)
}

#[cfg(target_os = "linux")]
fn unit_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| glide_core::paths::home().join(".config")).join("systemd/user").join(UNIT)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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

#[cfg(target_os = "linux")]
async fn systemctl(args: &[&str]) -> Result<()> {
    let st = tokio::process::Command::new("systemctl").arg("--user").args(args).status().await?;
    anyhow::ensure!(st.success(), "systemctl --user {} failed", args.join(" "));
    Ok(())
}

pub async fn install() -> Result<()> {
    let bin = install_binary()?;
    start_at_login(&bin).await
}

#[cfg(target_os = "linux")]
async fn start_at_login(bin: &Path) -> Result<()> {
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

// ---------- macOS ----------

#[cfg(target_os = "macos")]
const LABEL: &str = "io.github.siddhant-kashyap.glide";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_path() -> PathBuf {
    glide_core::paths::home().join("Library/LaunchAgents/io.github.siddhant-kashyap.glide.plist")
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn log_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        glide_core::paths::home().join("Library/Logs/glide.log")
    } else {
        glide_core::paths::data_dir().join("glide.log")
    }
}

/// The LaunchAgent: runs `glide daemon` at login and again if it crashes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_text(bin: &str, home: &str, log: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let path = format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:{home}/.npm-global/bin:{home}/.bun/bin:{home}/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>io.github.siddhant-kashyap.glide</string>
  <key>ProgramArguments</key><array><string>{bin}</string><string>daemon</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Interactive</string>
  <key>EnvironmentVariables</key><dict><key>PATH</key><string>{path}</string></dict>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        bin = esc(bin),
        path = esc(&path),
        log = esc(log),
    )
}

#[cfg(target_os = "macos")]
async fn launchctl(args: &[&str]) -> Result<std::process::Output> {
    Ok(tokio::process::Command::new("launchctl").args(args).output().await?)
}

#[cfg(target_os = "macos")]
fn gui_domain() -> String {
    let uid = std::process::Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    format!("gui/{}", uid.unwrap_or_else(|_| "501".into()))
}

#[cfg(target_os = "macos")]
async fn start_at_login(bin: &Path) -> Result<()> {
    let plist = plist_path();
    std::fs::create_dir_all(plist.parent().expect("plist folder"))?;
    let home = glide_core::paths::home();
    std::fs::create_dir_all(log_path().parent().expect("log folder"))?;
    std::fs::write(&plist, plist_text(&bin.display().to_string(), &home.display().to_string(), &log_path().display().to_string()))?;
    let domain = gui_domain();
    let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]).await;
    let out = launchctl(&["bootstrap", &domain, &plist.display().to_string()]).await?;
    anyhow::ensure!(out.status.success(), "launchctl bootstrap failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    println!("✓ Glide runs in the menu bar and starts at login  (log: {})", log_path().display());
    let (talk, stop) = crate::tray::shortcuts(&glide_core::Config::load().unwrap_or_default());
    println!(
        "✓ press {} to talk, {} to stop",
        glide_tray::shortcut_label(&talk),
        glide_tray::shortcut_label(&stop)
    );
    println!("\nmacOS asks once for each permission Glide needs; allow Glide in System Settings → Privacy & Security:");
    println!("  · Microphone (to hear you)  · Accessibility (to click and type)  · Screen & System Audio Recording (to see)");
    println!("  They belong to {}; after updating Glide you may need to allow it again.", bin.display());
    Ok(())
}

// ---------- Windows ----------

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// What the Run entry starts: the daemon with no console window (conhost --headless).
#[cfg_attr(not(windows), allow(dead_code))]
fn run_command(bin: &str, log: &str) -> String {
    format!("conhost.exe --headless \"{bin}\" daemon --log-file \"{log}\"")
}

#[cfg(windows)]
async fn start_at_login(bin: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let log = log_path();
    std::fs::create_dir_all(log.parent().expect("log folder"))?;
    let cmd = run_command(&bin.display().to_string(), &log.display().to_string());
    let st = std::process::Command::new("reg.exe")
        .args(["add", RUN_KEY, "/v", "Glide", "/t", "REG_SZ", "/d", &cmd, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    anyhow::ensure!(st.status.success(), "could not add Glide to the programs that start at sign-in");
    // Stop a running copy, then start the new one now.
    if let Some(s) = crate::local::connect().await.ok() {
        drop(s);
        let _ = std::process::Command::new("taskkill.exe").args(["/IM", "glide.exe", "/F", "/FI", &format!("PID ne {}", std::process::id())]).creation_flags(CREATE_NO_WINDOW).output();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    std::process::Command::new("conhost.exe")
        .args(["--headless", &bin.display().to_string(), "daemon", "--log-file", &log.display().to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("starting Glide")?;
    println!("✓ Glide runs in the notification area and starts at sign-in  (log: {})", log.display());
    let (talk, stop) = crate::tray::shortcuts(&glide_core::Config::load().unwrap_or_default());
    println!("✓ press {} to talk, {} to stop", glide_tray::shortcut_label(&talk), glide_tray::shortcut_label(&stop));
    let dir = bin.parent().expect("bin folder").display().to_string();
    if !std::env::var("PATH").unwrap_or_default().split(';').any(|p| p.eq_ignore_ascii_case(&dir)) {
        println!("  To use `glide` in a terminal, add {dir} to your PATH (Settings → System → About → Advanced system settings → Environment Variables).");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const EXT_UUID: &str = "glide@glide.local";
#[cfg(target_os = "linux")]
const EXT_FILES: &[(&str, &str)] = &[
    ("metadata.json", include_str!("../../gnome-extension/glide@glide.local/metadata.json")),
    ("extension.js", include_str!("../../gnome-extension/glide@glide.local/extension.js")),
    ("stylesheet.css", include_str!("../../gnome-extension/glide@glide.local/stylesheet.css")),
    ("desk.js", include_str!("../../gnome-extension/glide@glide.local/desk.js")),
];

#[cfg(target_os = "linux")]
fn ext_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| glide_core::paths::home().join(".local/share")).join("gnome-shell/extensions").join(EXT_UUID)
}

/// The notch UI: a GNOME Shell extension. Enabled by adding it to the user's list
/// (read-modify-write, never replacing other entries).
#[cfg(not(target_os = "linux"))]
pub async fn install_notch() -> Result<()> {
    println!("The notch is for GNOME on Linux; here Glide shows in the {}.", if cfg!(target_os = "macos") { "menu bar" } else { "notification area" });
    Ok(())
}

#[cfg(target_os = "linux")]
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
    stop_starting_at_login().await?;
    let bin = bin_path();
    if bin.exists() {
        // On Windows the running daemon's binary can only be renamed; it goes with the next install.
        if std::fs::remove_file(&bin).is_err() {
            let _ = std::fs::rename(&bin, bin.with_extension("old.exe"));
        }
        println!("✓ removed {}", bin.display());
    }
    println!("Your config and models are kept in {} and {}.", glide_core::paths::config_dir().display(), glide_core::paths::data_dir().display());
    Ok(())
}

#[cfg(target_os = "macos")]
async fn stop_starting_at_login() -> Result<()> {
    let _ = launchctl(&["bootout", &format!("{}/{LABEL}", gui_domain())]).await;
    let _ = std::fs::remove_file(plist_path());
    println!("✓ Glide no longer starts at login");
    Ok(())
}

#[cfg(windows)]
async fn stop_starting_at_login() -> Result<()> {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("reg.exe").args(["delete", RUN_KEY, "/v", "Glide", "/f"]).creation_flags(0x0800_0000).output();
    if let Some(s) = crate::local::connect().await.ok() {
        drop(s);
        let _ = std::process::Command::new("taskkill.exe").args(["/IM", "glide.exe", "/F", "/FI", &format!("PID ne {}", std::process::id())]).creation_flags(0x0800_0000).output();
    }
    println!("✓ Glide no longer starts at sign-in");
    Ok(())
}

#[cfg(target_os = "linux")]
async fn stop_starting_at_login() -> Result<()> {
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

    #[test]
    fn launch_agent_runs_daemon() {
        let p = super::plist_text("/Users/a b/.local/bin/glide", "/Users/a b", "/Users/a b/Library/Logs/glide.log");
        assert!(p.contains("<string>/Users/a b/.local/bin/glide</string><string>daemon</string>"));
        assert!(p.contains("<key>RunAtLoad</key><true/>"));
        assert!(p.contains("/opt/homebrew/bin"), "finds Homebrew's claude and codex");
        assert!(p.contains("<key>StandardErrorPath</key><string>/Users/a b/Library/Logs/glide.log</string>"));
    }

    #[test]
    fn run_entry_has_no_console() {
        let c = super::run_command(r"C:\Users\a\AppData\Local\Programs\Glide\glide.exe", r"C:\Users\a\glide.log");
        assert_eq!(c, r#"conhost.exe --headless "C:\Users\a\AppData\Local\Programs\Glide\glide.exe" daemon --log-file "C:\Users\a\glide.log""#);
    }
}
