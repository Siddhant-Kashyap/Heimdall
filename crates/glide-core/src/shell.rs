//! Bridge to the GNOME Shell extension, which acts as Glide's eyes and hands
//! (screenshots, pointer, keyboard, windows). The extension connects to the daemon
//! socket with `{"cmd":"watch","hands":true}`; requests go down that connection and
//! results come back on it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

type Reply = Result<Value, String>;

#[derive(Default)]
pub struct ShellBridge {
    conn: Mutex<Option<(u64, mpsc::UnboundedSender<String>)>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next: AtomicU64,
}

impl ShellBridge {
    /// A shell connection offers its hands. The newest one wins. Returns its id.
    pub fn attach(&self, tx: mpsc::UnboundedSender<String>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        *self.conn.lock().unwrap() = Some((id, tx));
        tracing::info!("screen control ready (GNOME Shell connected)");
        id
    }

    pub fn detach(&self, id: u64) {
        let mut c = self.conn.lock().unwrap();
        if c.as_ref().is_some_and(|(cid, _)| *cid == id) {
            *c = None;
            tracing::info!("screen control gone (GNOME Shell disconnected)");
        }
    }

    pub fn available(&self) -> bool {
        self.conn.lock().unwrap().is_some()
    }

    /// A result line from the extension: {"cmd":"rpc_result","id":N,"result":…} or {…,"error":"…"}.
    pub fn resolve(&self, msg: &Value) {
        let Some(id) = msg["id"].as_u64() else { return };
        let Some(tx) = self.pending.lock().unwrap().remove(&id) else { return };
        let r = match msg.get("error").and_then(Value::as_str) {
            Some(e) => Err(e.to_string()),
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(r);
    }

    /// Fire-and-forget message to the extension, e.g. {"type":"hands",…}.
    pub fn notify(&self, msg: &Value) -> bool {
        match self.conn.lock().unwrap().as_ref() {
            Some((_, c)) => c.send(msg.to_string()).is_ok(),
            None => false,
        }
    }

    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Reply {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let line = json!({"type": "rpc", "id": id, "method": method, "params": params}).to_string();
        let sent = match self.conn.lock().unwrap().as_ref() {
            Some((_, c)) => c.send(line).is_ok(),
            None => false,
        };
        if !sent {
            self.pending.lock().unwrap().remove(&id);
            return Err("Screen control is not available: the Glide GNOME Shell extension is not running \
                        (run `glide notch`, then log out and back in once)."
                .into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("the shell connection closed".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("the shell did not answer {method} in time"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_unavailable() {
        let b = std::sync::Arc::new(ShellBridge::default());
        assert!(b.call("x", json!({}), Duration::from_millis(50)).await.unwrap_err().contains("not available"));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let conn = b.attach(tx);
        let b2 = b.clone();
        tokio::spawn(async move {
            let line = rx.recv().await.unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["method"], "list_windows");
            b2.resolve(&json!({"cmd": "rpc_result", "id": v["id"], "result": [1, 2]}));
            let line = rx.recv().await.unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            b2.resolve(&json!({"cmd": "rpc_result", "id": v["id"], "error": "nope"}));
        });
        assert_eq!(b.call("list_windows", json!({}), Duration::from_secs(1)).await.unwrap(), json!([1, 2]));
        assert_eq!(b.call("click", json!({}), Duration::from_secs(1)).await.unwrap_err(), "nope");
        b.detach(conn);
        assert!(!b.available());
    }
}
