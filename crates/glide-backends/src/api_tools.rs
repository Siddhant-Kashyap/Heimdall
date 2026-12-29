//! Tools Glide gives to models that have no agent of their own (API / local models).
//! Every call goes through the [`Approver`] first.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};

use crate::Approver;

const MAX_OUTPUT: usize = 8_000;
const SHELL_TIMEOUT: Duration = Duration::from_secs(60);

pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

#[cfg(target_os = "linux")]
const SHELL_DESCRIPTION: &str = "Run a bash command on the user's Linux computer and return its output. \
    Start GUI apps in the background with `setsid -f`, e.g. `setsid -f xdg-open https://example.com`.";
#[cfg(target_os = "macos")]
const SHELL_DESCRIPTION: &str = "Run a zsh command on the user's Mac and return its output. \
    Open apps, files and links with `open`, e.g. `open https://example.com` or `open -a Safari`.";
#[cfg(windows)]
const SHELL_DESCRIPTION: &str = "Run a PowerShell command on the user's Windows PC and return its output. \
    Start apps, files and links with `Start-Process`, e.g. `Start-Process https://example.com`.";

/// The user's shell for one command: a login shell on Unix (so PATH matches their terminal).
fn shell_command(cmd: &str) -> tokio::process::Command {
    #[cfg(target_os = "linux")]
    let (bin, args) = ("bash", ["-lc"].as_slice());
    #[cfg(target_os = "macos")]
    let (bin, args) = ("zsh", ["-lc"].as_slice());
    #[cfg(windows)]
    let (bin, args) = ("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command"].as_slice());
    let mut c = tokio::process::Command::new(bin);
    c.args(args).arg(cmd);
    c
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "run_shell",
            description: SHELL_DESCRIPTION,
            parameters: json!({"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}),
        },
        ToolSpec {
            name: "read_file",
            description: "Read a text file.",
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
        },
        ToolSpec {
            name: "write_file",
            description: "Create or replace a text file.",
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}}, "required": ["path", "content"]}),
        },
    ]
}

/// Runs one tool call. Returns (output text, is_error).
pub async fn run(name: &str, args: &Value, approver: &dyn Approver, home: &PathBuf) -> (String, bool) {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (rule_tool, rule_input) = match name {
        "run_shell" => ("Bash", json!({"command": s("command")})),
        "read_file" => ("Read", json!({"file_path": expand(&s("path"), home)})),
        "write_file" => ("Write", json!({"file_path": expand(&s("path"), home)})),
        other => return (format!("unknown tool {other}"), true),
    };
    if !approver.approve(rule_tool, &rule_input).await {
        return ("The user declined this action. Do not retry it; tell the user it was not done.".into(), true);
    }
    match name {
        "run_shell" => shell(&s("command"), home).await,
        "read_file" => match tokio::fs::read_to_string(expand(&s("path"), home)).await {
            Ok(t) => (clip(t), false),
            Err(e) => (format!("error: {e}"), true),
        },
        "write_file" => {
            let p = expand(&s("path"), home);
            if let Some(dir) = p.parent() {
                let _ = tokio::fs::create_dir_all(dir).await;
            }
            match tokio::fs::write(&p, s("content")).await {
                Ok(()) => (format!("wrote {}", p.display()), false),
                Err(e) => (format!("error: {e}"), true),
            }
        }
        _ => unreachable!(),
    }
}

/// Output goes to temp files (not pipes) so background GUI apps cannot hold us open.
async fn shell(cmd: &str, home: &PathBuf) -> (String, bool) {
    let dir = std::env::temp_dir();
    let id = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let out_path = dir.join(format!("glide-sh-{id}.out"));
    let Ok(out) = std::fs::File::create(&out_path) else { return ("error: temp file".into(), true) };
    let Ok(err) = out.try_clone() else { return ("error: temp file".into(), true) };
    let child = shell_command(cmd)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (format!("error: {e}"), true),
    };
    let status = tokio::time::timeout(SHELL_TIMEOUT, child.wait()).await;
    let text = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_file(&out_path);
    match status {
        Ok(Ok(st)) => {
            let code = st.code().unwrap_or(-1);
            let body = if text.trim().is_empty() { "(no output)".to_string() } else { clip(text) };
            if code == 0 {
                (body, false)
            } else {
                (format!("exit code {code}\n{body}"), true)
            }
        }
        Ok(Err(e)) => (format!("error: {e}"), true),
        Err(_) => {
            let _ = child.start_kill();
            (format!("timed out after {}s\n{}", SHELL_TIMEOUT.as_secs(), clip(text)), true)
        }
    }
}

fn expand(p: &str, home: &PathBuf) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else if p == "~" {
        home.clone()
    } else {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb
        } else {
            home.join(pb)
        }
    }
}

fn clip(mut s: String) -> String {
    if s.len() > MAX_OUTPUT {
        let mut cut = MAX_OUTPUT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n…(truncated)");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    struct Yes;
    #[async_trait]
    impl Approver for Yes {
        async fn approve(&self, _: &str, _: &Value) -> bool {
            true
        }
    }
    struct No;
    #[async_trait]
    impl Approver for No {
        async fn approve(&self, _: &str, _: &Value) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn shell_runs_and_background_does_not_block() {
        let home = std::env::temp_dir();
        let (out, err) = run("run_shell", &json!({"command": "echo hi"}), &Yes, &home).await;
        assert_eq!((out.trim(), err), ("hi", false));
        let t = std::time::Instant::now();
        #[cfg(target_os = "linux")]
        let background = "setsid -f sleep 30; echo started";
        #[cfg(target_os = "macos")]
        let background = "(sleep 30 &) ; echo started";
        #[cfg(windows)]
        let background = "Start-Process -WindowStyle Hidden powershell -ArgumentList '-Command','Start-Sleep 30'; echo started";
        let (out, err) = run("run_shell", &json!({"command": background}), &Yes, &home).await;
        assert_eq!(out.trim(), "started");
        assert!(!err);
        assert!(t.elapsed() < Duration::from_secs(5), "blocked on background child");
        let (out, err) = run("run_shell", &json!({"command": "exit 3"}), &Yes, &home).await;
        assert!(err && out.starts_with("exit code 3"));
    }

    #[tokio::test]
    async fn declined_does_not_run() {
        let home = std::env::temp_dir();
        let marker = home.join(format!("glide-declined-{}", std::process::id()));
        let (out, err) = run("run_shell", &json!({"command": format!("touch {}", marker.display())}), &No, &home).await;
        assert!(err && out.contains("declined"));
        assert!(!marker.exists());
    }
}
