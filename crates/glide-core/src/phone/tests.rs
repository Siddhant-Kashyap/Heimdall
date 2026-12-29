use super::*;
use glide_backends::{HostTool, Part, ToolHost};
use glide_link::{LaptopBackend, Side};
use glide_mcp::Host;

/// An agent that acts on keywords, through the same host the real tools use.
struct Fake(Arc<PhoneHost>);

#[async_trait]
impl Backend for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn ensure_ready(&mut self) -> Result<()> {
        Ok(())
    }
    async fn reset(&mut self) -> Result<()> {
        Ok(())
    }
    async fn send(&mut self, text: &str, tx: UnboundedSender<BackendEvent>, cancel: CancellationToken) -> Result<()> {
        let say = match text {
            "open" => format!("{:?}", self.0.call_remote("phone_open_app", json!({"name": "Maps"})).await),
            "secret" => format!("{:?}", self.0.call_remote("phone_format", json!({})).await),
            "delete" => format!("confirmed: {}", self.0.confirm("Should I delete a.txt?".into()).await),
            "wait" => {
                cancel.cancelled().await;
                let _ = tx.send(BackendEvent::Cancelled);
                return Ok(());
            }
            t => format!("you said {t}"),
        };
        let _ = tx.send(BackendEvent::TextDelta { text: say });
        let _ = tx.send(BackendEvent::Done { session_id: None, cost_usd: None, duration_ms: None });
        Ok(())
    }
}

struct FakePhone;
#[async_trait]
impl ToolHost for FakePhone {
    fn tools(&self) -> Vec<HostTool> {
        vec![HostTool { name: "open_app".into(), description: "Open an app".into(), schema: json!({"type": "object"}) }]
    }
    async fn call(&self, name: &str, args: &Value) -> (Vec<Part>, bool) {
        let shot = Part::Image { data: "SlBH".into(), mime: "image/jpeg".into() };
        (vec![Part::Text(format!("{name} {}", args["name"].as_str().unwrap())), shot], false)
    }
}

struct Rig {
    phones: Arc<Phones>,
    dir: PathBuf,
}

impl Rig {
    async fn new(tag: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("glide-phone-{tag}-{}", std::process::id()));
        let make: MakeAgent = Arc::new(|host, _| Box::pin(async move { Ok(Agent { backend: Box::new(Fake(host)), _keep: None }) }));
        let phones = Phones::with(dir.join("phones.json"), Net::Direct(None), make, Box::new(|_| {})).await.unwrap();
        Rig { phones, dir }
    }

    /// Trusts a new phone, as pairing would, and connects it.
    async fn phone(&self, trusted: bool, side: Arc<dyn Fn(Side) + Send + Sync>) -> LaptopBackend {
        self.device(trusted, side, Arc::new(FakePhone)).await
    }

    /// Like `phone`, offering `tools` (none for Glide Remote).
    async fn device(&self, trusted: bool, side: Arc<dyn Fn(Side) + Send + Sync>, tools: Arc<dyn ToolHost>) -> LaptopBackend {
        let key = glide_link::new_key();
        if trusted {
            self.phones.trusted.lock().unwrap().phones.push(Phone { id: key.public().to_string(), name: "Pixel".into() });
        }
        self.phones.open().await.unwrap();
        let addr = self.phones.endpoint.lock().await.as_ref().unwrap().addr();
        LaptopBackend::new(Net::Direct(Some(addr.clone())), key, addr.id, tools, side)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn ask(b: &mut LaptopBackend, text: &str) -> String {
    let (tx, mut rx) = unbounded_channel();
    tokio::time::timeout(Duration::from_secs(15), b.send(text, tx, CancellationToken::new())).await.unwrap().unwrap();
    let mut out = String::new();
    while let Some(e) = rx.recv().await {
        match e {
            BackendEvent::TextDelta { text } => out += &text,
            BackendEvent::Error { message } => out += &format!("ERROR {message}"),
            _ => {}
        }
    }
    out
}

#[tokio::test]
async fn talks_and_uses_the_phones_tools() {
    let rig = Rig::new("talk").await;
    let mut p = rig.phone(true, Arc::new(|_| {})).await;
    assert_eq!(ask(&mut p, "hi").await, "you said hi");
    assert_eq!(ask(&mut p, "open").await, r#"Ok(RemoteReply { text: "open_app Maps", image: Some("SlBH") })"#);
    assert!(ask(&mut p, "secret").await.contains("no such tool"));
}

#[tokio::test]
async fn questions_go_to_the_phone() {
    let rig = Rig::new("ask").await;
    for yes in [true, false] {
        let answers: Arc<Mutex<Option<glide_link::Answers>>> = Default::default();
        let a = answers.clone();
        let mut p = rig
            .phone(true, Arc::new(move |s| {
                if let Side::Question { id, text } = s {
                    assert_eq!(text, "Should I delete a.txt?");
                    a.lock().unwrap().as_ref().unwrap().send(id, yes);
                }
            }))
            .await;
        *answers.lock().unwrap() = Some(p.answers());
        assert_eq!(ask(&mut p, "delete").await, format!("confirmed: {yes}"));
    }
}

#[tokio::test]
async fn cancel_then_ask_again() {
    let rig = Rig::new("cancel").await;
    let mut p = rig.phone(true, Arc::new(|_| {})).await;
    let cancel = CancellationToken::new();
    let (tx, _rx) = unbounded_channel();
    let c = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        c.cancel();
    });
    p.send("wait", tx, cancel).await.unwrap();
    assert_eq!(ask(&mut p, "again").await, "you said again");
}

#[tokio::test]
async fn strangers_and_unpaired_phones_are_refused() {
    let rig = Rig::new("trust").await;
    let mut stranger = rig.phone(false, Arc::new(|_| {})).await;
    assert!(ask(&mut stranger, "hi").await.contains("isn't paired"));
    let mut p = rig.phone(true, Arc::new(|_| {})).await;
    assert_eq!(ask(&mut p, "hi").await, "you said hi");
    assert_eq!(rig.phones.unpair("pixel").unwrap(), 1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = ask(&mut p, "hi").await;
    assert!(r.starts_with("ERROR"), "{r}");
    assert!(ask(&mut p, "hi").await.contains("isn't paired"));
}

#[test]
fn shows_only_what_was_said() {
    assert_eq!(said("hello"), "hello");
    let mut c = glide_shared::convo::Convo::default();
    c.started(1, "first", 0);
    c.cut(glide_shared::convo::Cut::Interrupted, "");
    assert_eq!(said(&c.compose("second")), "second");
}

#[test]
fn a_device_without_tools_gets_the_remote_prompt() {
    let remote = PhoneHost::new(vec![]);
    assert_eq!(prompt_for(&remote.tools), prompt::REMOTE_PROMPT);
    let phone = PhoneHost::new(vec![Tool { name: "open_app".into(), description: "Open an app".into(), schema: json!({"type": "object"}) }]);
    assert_eq!(prompt_for(&phone.tools), prompt::PHONE_PROMPT);
}

/// Glide Remote offers no tools: it only talks to this computer's agent.
struct NoTools;
#[async_trait]
impl ToolHost for NoTools {
    fn tools(&self) -> Vec<HostTool> {
        vec![]
    }
    async fn call(&self, _: &str, _: &Value) -> (Vec<Part>, bool) {
        (vec![Part::Text("no such tool".into())], true)
    }
}

#[tokio::test]
async fn a_remote_without_tools_can_ask() {
    let rig = Rig::new("remote").await;
    let mut r = rig.device(true, Arc::new(|_| {}), Arc::new(NoTools)).await;
    assert_eq!(ask(&mut r, "hi").await, "you said hi");
    // Its session offers the agent no device tools.
    let s = rig.phones.sessions.lock().unwrap().values().next().cloned().unwrap();
    assert!(s.tools.is_empty());
}

/// The web remote end to end, through iroh's public relays: pair with a code, ask, answer a
/// question. Needs the network, Node and `crates/glide-web/build.sh` to have run.
#[tokio::test]
#[ignore = "needs network, node and crates/glide-web/build.sh"]
async fn glide_remote_pairs_and_talks_over_the_internet() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pkg = root.join("target/glide-web-node");
    assert!(pkg.join("glide_web.js").exists(), "run crates/glide-web/build.sh first");
    let dir = std::env::temp_dir().join(format!("glide-phone-web-{}", std::process::id()));
    let make: MakeAgent = Arc::new(|host, _| Box::pin(async move { Ok(Agent { backend: Box::new(Fake(host)), _keep: None }) }));
    let phones = Phones::with(dir.join("phones.json"), Net::Internet, make, Box::new(|_| {})).await.unwrap();

    let (events, mut rx) = unbounded_channel();
    let (yes, answer) = oneshot::channel();
    tokio::spawn({
        let p = phones.clone();
        async move { p.pair(events, answer).await }
    });
    let PairEvent::Code { words } = next(&mut rx).await else { panic!("no code") };
    let node = tokio::process::Command::new("node")
        .arg(root.join("crates/glide-web/tests/remote.cjs"))
        .arg(&pkg)
        .args(words.split_whitespace())
        .output();
    let mut node = tokio::spawn(async move { tokio::time::timeout(Duration::from_secs(120), node).await });
    let asking = tokio::select! {
        e = next(&mut rx) => e,
        out = &mut node => {
            let out = out.unwrap().expect("the remote took too long").unwrap();
            panic!("the remote stopped before pairing: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        }
    };
    assert_eq!(asking, PairEvent::Asking { name: "Test remote".into() });
    yes.send(true).unwrap();
    assert_eq!(next(&mut rx).await, PairEvent::Paired { name: "Test remote".into() });

    let out = node.await.unwrap().expect("the remote took too long").unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("hi: you said hi"), "{text}");
    assert!(text.contains("delete: confirmed: true"), "{text}");
}

async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<PairEvent>) -> PairEvent {
    tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.unwrap().unwrap()
}

/// For trying the web remote by hand: a stand-in computer with the fake agent, reachable
/// over the internet for 10 minutes. It prints a pairing code and says yes to the first
/// device. `GLIDE_REMOTE_DEV=1 cargo test -p glide-core serve_a_stand_in -- --ignored --nocapture`
/// Try "hi", "delete" (asks a question) and "wait" (runs until stopped).
#[tokio::test]
#[ignore = "manual: serves a stand-in computer for the web remote"]
async fn serve_a_stand_in_computer_for_the_web_remote() {
    if std::env::var("GLIDE_REMOTE_DEV").is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("glide-phone-dev-{}", std::process::id()));
    let make: MakeAgent = Arc::new(|host, _| Box::pin(async move { Ok(Agent { backend: Box::new(Fake(host)), _keep: None }) }));
    let phones = Phones::with(dir.join("phones.json"), Net::Internet, make, Box::new(|t| println!("notice: {t}"))).await.unwrap();
    let (events, mut rx) = unbounded_channel();
    let (yes, answer) = oneshot::channel();
    tokio::spawn({
        let p = phones.clone();
        async move { p.pair(events, answer).await }
    });
    let mut yes = Some(yes);
    let serve = async {
        while let Some(e) = rx.recv().await {
            println!("pairing: {e:?}");
            if matches!(e, PairEvent::Asking { .. }) {
                let _ = yes.take().map(|y| y.send(true));
            }
        }
        std::future::pending::<()>().await
    };
    let _ = tokio::time::timeout(Duration::from_secs(600), serve).await;
    let _ = std::fs::remove_dir_all(&dir);
}
