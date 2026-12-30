//! Paired phones: who may connect, and a separate agent session for each of them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use glide_backends::{Backend, BackendEvent};
use glide_link::proto::{read, write, ToLaptop, ToPhone, Tool};
use glide_link::{pair, Code, EndpointId, LinkEndpoint, Net, SecretKey, LINK_ALPN, PAIR_ALPN};
use glide_mcp::{RemoteReply, RemoteTool};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::{confirm, paths, prompt, write_private, Config, Runtime};

/// The phone may have to ask its user first.
const TOOL_TIMEOUT: Duration = Duration::from_secs(90);
/// A little longer than the phone needs to read the question out.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(45);
/// How long an agent is kept for a phone that went away.
const KEEP: Duration = Duration::from_secs(15 * 60);
const MAX_TOOLS: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Phone {
    pub id: String,
    pub name: String,
}

/// This computer's permanent key and the phones it trusts. Readable by the user only.
#[derive(Default, Serialize, Deserialize)]
struct Trusted {
    key: String,
    phones: Vec<Phone>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Trusted {
    fn load(path: &std::path::Path) -> Result<Trusted> {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).with_context(|| format!("reading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok(Trusted { key: hex(&glide_link::new_key().to_bytes()), phones: vec![] })
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save(&self, path: &std::path::Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("tmp");
        write_private(&tmp, &serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    fn secret(&self) -> Result<SecretKey> {
        self.key.parse().map_err(|_| anyhow::anyhow!("the saved key is damaged"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairEvent {
    Code { words: String },
    /// This phone knows the code. Trust it?
    Asking { name: String },
    Paired { name: String },
    Failed { message: String },
}

/// Makes the agent for one phone. Tests put a fake one here.
type MakeAgent = Arc<dyn Fn(Arc<PhoneHost>, Vec<String>) -> AgentFuture + Send + Sync>;
type AgentFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Agent>> + Send>>;

pub struct Agent {
    backend: Box<dyn Backend>,
    /// Removed when the agent goes away.
    _keep: Option<(glide_mcp::McpServer, TempFile)>,
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct Phones {
    file: PathBuf,
    net: Net,
    make: MakeAgent,
    notice: Box<dyn Fn(&str) + Send + Sync>,
    trusted: Mutex<Trusted>,
    endpoint: tokio::sync::Mutex<Option<LinkEndpoint>>,
    pairing: tokio::sync::Mutex<()>,
    sessions: Mutex<HashMap<EndpointId, Arc<Session>>>,
}

struct Session {
    host: Arc<PhoneHost>,
    agent: Arc<tokio::sync::Mutex<Agent>>,
    tools: Vec<String>,
    /// Hangs up the current connection.
    line: Mutex<CancellationToken>,
    visit: AtomicU64,
}

impl Phones {
    /// Starts answering paired phones, if there are any.
    pub async fn start(cfg: &Config, rt: &Arc<Runtime>) -> Result<Arc<Phones>> {
        let weak = Arc::downgrade(rt);
        let (cfg, w) = (cfg.clone(), weak.clone());
        let make: MakeAgent = Arc::new(move |host, tools| {
            host.rt.lock().unwrap().clone_from(&w);
            let cfg = cfg.clone();
            Box::pin(async move { real_agent(&cfg, host, tools).await })
        });
        let notice = Box::new(move |t: &str| {
            if let Some(rt) = weak.upgrade() {
                rt.show_notice(t);
            }
        });
        Self::with(paths::data_dir().join("phones.json"), Net::Internet, make, notice).await
    }

    async fn with(file: PathBuf, net: Net, make: MakeAgent, notice: Box<dyn Fn(&str) + Send + Sync>) -> Result<Arc<Phones>> {
        let me = Arc::new(Phones {
            trusted: Mutex::new(Trusted::load(&file)?),
            file,
            net,
            make,
            notice,
            endpoint: Default::default(),
            pairing: Default::default(),
            sessions: Default::default(),
        });
        // Without phones there is nothing to answer, so stay off the network.
        if !me.list().is_empty() {
            me.open().await?;
        }
        Ok(me)
    }

    pub fn list(&self) -> Vec<Phone> {
        self.trusted.lock().unwrap().phones.clone()
    }

    /// Forgets a phone, by name, and hangs up on it. Returns how many matched.
    pub fn unpair(&self, name: &str) -> Result<usize> {
        let gone: Vec<Phone> = {
            let mut t = self.trusted.lock().unwrap();
            let (gone, stay) = std::mem::take(&mut t.phones).into_iter().partition(|p: &Phone| p.name.eq_ignore_ascii_case(name.trim()));
            t.phones = stay;
            t.save(&self.file)?;
            gone
        };
        for p in &gone {
            if let Some(s) = p.id.parse().ok().and_then(|id: EndpointId| self.sessions.lock().unwrap().remove(&id)) {
                s.line.lock().unwrap().cancel();
            }
        }
        Ok(gone.len())
    }

    /// Shows a code and waits for a phone. `answer` is the user's yes or no.
    pub async fn pair(self: &Arc<Self>, events: UnboundedSender<PairEvent>, answer: oneshot::Receiver<bool>) {
        let Ok(_one) = self.pairing.try_lock() else {
            let _ = events.send(PairEvent::Failed { message: "Another pairing is already running.".into() });
            return;
        };
        let last = match self.try_pair(&events, answer).await {
            Ok(name) => PairEvent::Paired { name },
            Err(e) => PairEvent::Failed { message: format!("{e:#}") },
        };
        let _ = events.send(last);
    }

    async fn try_pair(self: &Arc<Self>, events: &UnboundedSender<PairEvent>, answer: oneshot::Receiver<bool>) -> Result<String> {
        let code = Code::random()?;
        let c = code.clone();
        let keys = tokio::task::spawn_blocking(move || c.keys()).await??;
        let ep = self.net.endpoint(keys.meeting, PAIR_ALPN).await.context("I can't use the network")?;
        if matches!(self.net, Net::Internet) && tokio::time::timeout(Duration::from_secs(15), ep.online()).await.is_err() {
            bail!("I can't get online. Check this computer's internet connection.");
        }
        let me = pair::Peer { id: self.trusted.lock().unwrap().secret()?.public(), name: computer_name() };
        let _ = events.send(PairEvent::Code { words: code.to_string() });
        let ask = |name: String| async move {
            let _ = events.send(PairEvent::Asking { name });
            answer.await.unwrap_or(false)
        };
        let done = tokio::select! {
            r = tokio::time::timeout(pair::CODE_LIFE, pair::host(&ep, keys.proof, me, ask)) =>
                r.unwrap_or_else(|_| Err(anyhow::anyhow!("The code ran out. Run `glide pair` again for a new one."))),
            _ = events.closed() => Err(anyhow::anyhow!("stopped")),
        };
        ep.close().await;
        let peer = done?;
        {
            let mut t = self.trusted.lock().unwrap();
            t.phones.retain(|p| p.id != peer.id.to_string());
            t.phones.push(Phone { id: peer.id.to_string(), name: peer.name.clone() });
            t.save(&self.file)?;
        }
        self.open().await?;
        // Until this computer is online, the new device can't look up its address, and a
        // remote connects straight after pairing.
        let ep = self.endpoint.lock().await.clone();
        if let (Some(ep), Net::Internet) = (ep, &self.net) {
            let _ = tokio::time::timeout(Duration::from_secs(15), ep.online()).await;
        }
        Ok(peer.name)
    }

    /// Starts listening for paired phones, once.
    async fn open(self: &Arc<Self>) -> Result<()> {
        let mut slot = self.endpoint.lock().await;
        if slot.is_some() {
            return Ok(());
        }
        let key = self.trusted.lock().unwrap().secret()?;
        let ep = self.net.endpoint(key, LINK_ALPN).await?;
        *slot = Some(ep.clone());
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let Some(me) = me.upgrade() else { break };
                tokio::spawn(async move {
                    let Ok(conn) = incoming.await else { return };
                    let id = conn.remote_id();
                    let Some(phone) = me.list().into_iter().find(|p| p.id == id.to_string()) else {
                        conn.close(1u32.into(), b"not paired");
                        return;
                    };
                    if let Err(e) = me.serve(&conn, id, &phone).await {
                        tracing::info!("phone {}: {e:#}", phone.name);
                    }
                    conn.close(0u32.into(), b"bye");
                });
            }
        });
        Ok(())
    }

    /// The phone's session, new or from its last visit.
    async fn session(&self, id: EndpointId, tools: Vec<Tool>) -> Result<Arc<Session>> {
        let host = Arc::new(PhoneHost::new(tools));
        let names: Vec<String> = host.tools.iter().map(|t| t.name.clone()).collect();
        if let Some(s) = self.sessions.lock().unwrap().get(&id).filter(|s| s.tools == names).cloned() {
            return Ok(s);
        }
        let allowed = names.iter().map(|n| format!("mcp__glide__{n}")).collect();
        let agent = (self.make)(host.clone(), allowed).await?;
        let s = Arc::new(Session {
            host,
            agent: Arc::new(tokio::sync::Mutex::new(agent)),
            tools: names,
            line: Default::default(),
            visit: AtomicU64::new(0),
        });
        self.sessions.lock().unwrap().insert(id, s.clone());
        Ok(s)
    }

    async fn serve(self: &Arc<Self>, conn: &glide_link::LinkConnection, id: EndpointId, phone: &Phone) -> Result<()> {
        let (mut send, mut recv) = conn.accept_bi().await?;
        let ToLaptop::Hello { tools } = read(&mut recv).await? else { bail!("unexpected first message") };
        let s = self.session(id, tools).await?;
        let gone = CancellationToken::new();
        // One connection per phone: a new one replaces the old.
        std::mem::replace(&mut *s.line.lock().unwrap(), gone.clone()).cancel();
        // It may have been unpaired while the agent was starting.
        if !self.list().iter().any(|p| p.id == phone.id) {
            bail!("not paired any more");
        }
        let visit = s.visit.fetch_add(1, Ordering::SeqCst) + 1;
        tracing::info!("phone connected: {}", phone.name);

        let (out, mut out_rx) = unbounded_channel::<ToPhone>();
        s.host.attach(out.clone());
        let writer = tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if write(&mut send, &m).await.is_err() {
                    break;
                }
            }
        });
        {
            let agent = s.agent.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let mut a = agent.lock().await;
                let _ = out.send(ToPhone::Ready { backend: a.backend.name().into() });
                if let Err(e) = a.backend.ensure_ready().await {
                    tracing::warn!("starting the agent for the phone: {e:#}");
                }
            });
        }

        let mut current: Option<(u64, CancellationToken)> = None;
        let end = loop {
            let m = tokio::select! {
                m = read::<ToLaptop>(&mut recv) => m,
                _ = gone.cancelled() => break Ok(()),
            };
            match m {
                Ok(ToLaptop::Ask { turn, text }) => {
                    if let Some((_, c)) = current.take() {
                        c.cancel();
                    }
                    (self.notice)(&format!("{}: “{}”", phone.name, said(&text)));
                    confirm::log_action(json!({"tool": "phone", "phone": phone.name, "request": said(&text)}));
                    let cancel = gone.child_token();
                    current = Some((turn, cancel.clone()));
                    tokio::spawn(run(s.agent.clone(), turn, text, cancel, out.clone()));
                }
                Ok(ToLaptop::Cancel { turn }) => {
                    if current.as_ref().is_some_and(|c| c.0 == turn) {
                        current.take().unwrap().1.cancel();
                    }
                    s.host.drop_waiting();
                }
                Ok(ToLaptop::Reset) => {
                    let agent = s.agent.clone();
                    tokio::spawn(async move { agent.lock().await.backend.reset().await });
                }
                Ok(ToLaptop::ToolResult { id, text, is_error, image }) => s.host.tool_done(id, if is_error { Err(text) } else { Ok(RemoteReply { text, image }) }),
                Ok(ToLaptop::Answer { id, yes }) => s.host.answered(id, yes),
                Ok(ToLaptop::Hello { .. }) => {}
                Err(e) => break if conn.close_reason().is_some() { Ok(()) } else { Err(e) },
            }
        };
        // Nobody is there to say yes or to hear the answer, so stop working.
        gone.cancel();
        writer.abort();
        if s.visit.load(Ordering::SeqCst) == visit {
            s.host.detach();
            let me = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(KEEP).await;
                if let Some(me) = me.upgrade() {
                    let mut all = me.sessions.lock().unwrap();
                    if all.get(&id).is_some_and(|s| s.visit.load(Ordering::SeqCst) == visit) {
                        all.remove(&id);
                    }
                }
            });
        }
        tracing::info!("phone left: {}", phone.name);
        end
    }
}

/// The user's own words, without the note the phone may put in front.
fn said(text: &str) -> String {
    let t = if text.starts_with("[Note from Glide") { text.rsplit("]\n\n").next().unwrap_or(text) } else { text };
    t.trim().chars().take(120).collect()
}

async fn run(agent: Arc<tokio::sync::Mutex<Agent>>, turn: u64, text: String, cancel: CancellationToken, out: UnboundedSender<ToPhone>) {
    let (tx, mut rx) = unbounded_channel();
    let work = async {
        let mut a = agent.lock().await;
        if cancel.is_cancelled() {
            let _ = tx.send(BackendEvent::Cancelled);
        } else if let Err(e) = a.backend.send(&text, tx.clone(), cancel.clone()).await {
            let _ = tx.send(BackendEvent::Error { message: format!("{e:#}") });
        }
        drop(tx);
    };
    let pass = async {
        while let Some(event) = rx.recv().await {
            let _ = out.send(ToPhone::Event { turn, event });
        }
    };
    tokio::join!(work, pass);
}

async fn real_agent(cfg: &Config, host: Arc<PhoneHost>, tools: Vec<String>) -> Result<Agent> {
    static N: AtomicU64 = AtomicU64::new(0);
    let mcp = glide_mcp::start(host.clone(), glide_mcp::Rules::new(paths::home())).await?;
    let file = paths::runtime_dir().join(format!("glide-mcp-{}-phone{}.json", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let file = TempFile(write_private(&file, &mcp.claude_config().to_string())?);
    let backend = crate::make_backend(cfg, &mcp, &file.0, host.clone(), prompt_for(&host.tools), &tools)?;
    Ok(Agent { backend, _keep: Some((mcp, file)) })
}

/// A phone offers tools of its own; Glide Remote offers none and only controls this computer.
fn prompt_for(tools: &[RemoteTool]) -> &'static str {
    if tools.is_empty() { prompt::REMOTE_PROMPT } else { prompt::PHONE_PROMPT }
}

/// What phones and remotes call this computer: its network name, without a `.local` ending.
pub fn computer_name() -> String {
    let n = gethostname::gethostname().to_string_lossy().trim().to_string();
    let n = n.strip_suffix(".local").unwrap_or(&n);
    if n.is_empty() { "My laptop".into() } else { n.to_string() }
}

/// Connects the agent's tools to the phone: its actions, and questions for the user.
pub struct PhoneHost {
    rt: Mutex<Weak<Runtime>>,
    tools: Vec<RemoteTool>,
    /// What each tool is called on the phone.
    names: HashMap<String, String>,
    out: Mutex<Option<UnboundedSender<ToPhone>>>,
    next: AtomicU64,
    calls: Mutex<HashMap<u64, oneshot::Sender<Result<RemoteReply, String>>>>,
    questions: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
}

impl PhoneHost {
    fn new(offered: Vec<Tool>) -> PhoneHost {
        let mut names = HashMap::new();
        let tools = offered
            .into_iter()
            .filter(|t| (1..=40).contains(&t.name.len()) && t.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') && t.schema.is_object())
            .take(MAX_TOOLS)
            .map(|t| {
                let name = if t.name.starts_with("phone_") { t.name.clone() } else { format!("phone_{}", t.name) };
                names.insert(name.clone(), t.name);
                RemoteTool { name, description: format!("On the user's phone: {}", t.description), schema: t.schema }
            })
            .collect();
        PhoneHost {
            rt: Default::default(),
            tools,
            names,
            out: Default::default(),
            next: AtomicU64::new(1),
            calls: Default::default(),
            questions: Default::default(),
        }
    }

    fn send(&self, m: ToPhone) -> bool {
        self.out.lock().unwrap().as_ref().is_some_and(|o| o.send(m).is_ok())
    }
    fn attach(&self, out: UnboundedSender<ToPhone>) {
        self.drop_waiting();
        *self.out.lock().unwrap() = Some(out);
    }
    fn detach(&self) {
        *self.out.lock().unwrap() = None;
        self.drop_waiting();
    }
    /// Unanswered questions count as no.
    fn drop_waiting(&self) {
        self.calls.lock().unwrap().clear();
        self.questions.lock().unwrap().clear();
    }
    fn tool_done(&self, id: u64, r: Result<RemoteReply, String>) {
        if let Some(tx) = self.calls.lock().unwrap().remove(&id) {
            let _ = tx.send(r);
        }
    }
    fn answered(&self, id: u64, yes: bool) {
        if let Some(tx) = self.questions.lock().unwrap().remove(&id) {
            let _ = tx.send(yes);
        }
    }
}

#[async_trait]
impl glide_mcp::Host for PhoneHost {
    async fn confirm(&self, question: String) -> bool {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.questions.lock().unwrap().insert(id, tx);
        if !self.send(ToPhone::Question { id, text: question }) {
            return false;
        }
        let yes = matches!(tokio::time::timeout(QUESTION_TIMEOUT, rx).await, Ok(Ok(true)));
        self.questions.lock().unwrap().remove(&id);
        self.send(ToPhone::QuestionOver { id });
        yes
    }

    fn say(&self, text: String) {
        self.send(ToPhone::Say { text });
    }

    fn log_action(&self, entry: Value) {
        confirm::log_action(entry);
    }

    async fn screen(&self, method: &str, params: Value) -> Result<Value, String> {
        let rt = self.rt.lock().unwrap().upgrade();
        match rt {
            Some(rt) => rt.screen(method, params).await,
            None => Err("Glide is shutting down".into()),
        }
    }

    fn remote_tools(&self) -> Vec<RemoteTool> {
        self.tools.clone()
    }

    async fn call_remote(&self, name: &str, args: Value) -> Result<RemoteReply, String> {
        let real = self.names.get(name).cloned().ok_or("there is no such tool")?;
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.calls.lock().unwrap().insert(id, tx);
        if !self.send(ToPhone::Tool { id, name: real, args }) {
            return Err("The phone is not connected.".into());
        }
        let r = tokio::time::timeout(TOOL_TIMEOUT, rx).await;
        self.calls.lock().unwrap().remove(&id);
        match r {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("The phone disconnected or the user stopped this.".into()),
            Err(_) => Err("The phone did not answer. It may or may not have done this.".into()),
        }
    }
}

#[cfg(test)]
mod tests;
