//! A microphone with Glide's own voice (and any other sound the computer plays) removed,
//! so the user can talk while Glide is speaking through the speakers.
//!
//! Uses PipeWire's WebRTC echo canceller in a private helper process. It adds its own
//! virtual source and leaves the user's default devices alone.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::listen::Mic;
use crate::stt::SAMPLE_RATE;

/// Kills the process when dropped.
pub(crate) struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `setpriv --pdeathsig` so helpers never outlive Glide, even if it is killed.
/// (The signal is tied to the spawning thread: spawn from one that lives long enough.)
fn helper(bin: &str) -> Command {
    let mut c = Command::new("setpriv");
    c.args(["--pdeathsig", "TERM", bin]).stdin(Stdio::null()).stderr(Stdio::null());
    c
}

pub struct EchoCanceller {
    proc: Proc,
    source: String,
    conf: PathBuf,
}

impl Drop for EchoCanceller {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.conf);
    }
}

fn config(name: &str, mic: Option<&str>) -> String {
    let to = |n: &str| format!("target.object = \"{n}\"");
    let target = mic.map(to).unwrap_or_default();
    // Test hook: listen to this output instead of the default speakers.
    let speaker = std::env::var("GLIDE_SPEAKER_NODE").map(|n| to(&n)).unwrap_or_default();
    format!(
        r#"context.properties = {{ log.level = 1 }}
context.spa-libs = {{ audio.convert.* = audioconvert/libspa-audioconvert support.* = support/libspa-support }}
context.modules = [
  {{ name = libpipewire-module-rt args = {{ nice.level = -11 }} flags = [ ifexists nofail ] }}
  {{ name = libpipewire-module-protocol-native }}
  {{ name = libpipewire-module-client-node }}
  {{ name = libpipewire-module-adapter }}
  {{ name = libpipewire-module-echo-cancel args = {{
      library.name = aec/libspa-aec-webrtc
      monitor.mode = true
      audio.rate = 48000
      audio.channels = 1
      audio.position = [ MONO ]
      aec.args = {{ webrtc.gain_control = false webrtc.noise_suppression = true }}
      capture.props = {{ node.name = "{name}-capture" node.passive = true {target} }}
      source.props = {{ node.name = "{name}" node.description = "Glide microphone (echo cancelled)" priority.session = 0 }}
      sink.props = {{ node.name = "{name}-sink" node.passive = true {speaker} }}
  }} }}
]
"#
    )
}

impl EchoCanceller {
    /// `dir`: a private directory for the helper's config. `mic`: capture from this
    /// PipeWire node instead of the default microphone.
    pub fn start(dir: &Path, mic: Option<&str>) -> Result<EchoCanceller> {
        let source = format!("glide-echo-{}", std::process::id());
        let conf = dir.join(format!("{source}.conf"));
        std::fs::write(&conf, config(&source, mic)).with_context(|| format!("writing {}", conf.display()))?;
        let child = helper("pipewire").arg("-c").arg(&conf).stdout(Stdio::null()).spawn().context("starting pipewire")?;
        let mut ec = EchoCanceller { proc: Proc(child), source, conf };
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(4) {
            if !ec.alive() {
                bail!("PipeWire's echo canceller is not available");
            }
            if ec.source_exists() {
                return Ok(ec);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("the echo canceller did not start")
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.proc.0.try_wait(), Ok(None))
    }

    fn source_exists(&self) -> bool {
        Command::new("pw-cli")
            .args(["ls", "Node"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{}\"", self.source)))
    }

    /// Opens the echo-cancelled microphone.
    pub fn open(&self) -> Result<Mic> {
        record_from(&self.source)
    }
}

/// Records from one PipeWire node.
pub(crate) fn record_from(node: &str) -> Result<Mic> {
    let mut child = helper("pw-record")
            .args(["--target", node, "--rate", &SAMPLE_RATE.to_string()])
            .args(["--channels", "1", "--format", "f32", "--latency", "30ms", "--raw"])
            // Never fall back to the plain microphone: Glide would hear itself.
            .args(["--properties", "{ node.dont-fallback = true node.dont-reconnect = true }"])
            .arg("-")
            .stdout(Stdio::piped())
            .spawn()
            .context("starting pw-record")?;
        let out = child.stdout.take().context("pw-record has no output")?;
        Ok(Mic::from_reader(out, Proc(child)))
}
