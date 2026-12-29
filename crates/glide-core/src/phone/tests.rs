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
