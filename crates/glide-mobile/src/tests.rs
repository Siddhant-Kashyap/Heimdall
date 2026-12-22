use super::*;
use axum::response::IntoResponse;
use serde_json::json;
use std::time::Duration;

type Seen = Arc<Mutex<Vec<Value>>>;

/// An OpenAI-style server that answers each request with the next script: (delay, chunks).
fn server(rt: &tokio::runtime::Runtime, scripts: Vec<(u64, Vec<Value>)>) -> (String, Seen) {
    let seen: Seen = Default::default();
    let (s2, scripts) = (seen.clone(), Arc::new(scripts));
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (seen, scripts) = (s2.clone(), scripts.clone());
            async move {
                let i = {
                    let mut s = seen.lock().unwrap();
                    s.push(body);
                    (s.len() - 1).min(scripts.len() - 1)
                };
                tokio::time::sleep(Duration::from_millis(scripts[i].0)).await;
                let sse: String = scripts[i].1.iter().map(|c| format!("data: {}\n\n", json!({"choices": [{"delta": c}]}))).collect();
                ([("content-type", "text/event-stream")], sse).into_response()
            }
        }),
    );
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    rt.spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, seen)
}

struct Phone(Mutex<Vec<String>>);
impl PhoneTools for Phone {
    fn run(&self, name: String, args_json: String) -> ToolReply {
        self.0.lock().unwrap().push(format!("{name} {args_json}"));
        ToolReply { text: "opened Maps".into(), is_error: false, image: None }
    }
}

struct Log(Mutex<std::sync::mpsc::Sender<(u64, Event)>>);
impl Listener for Log {
    fn on_event(&self, turn: u64, event: Event) {
        let _ = self.0.lock().unwrap().send((turn, event));
    }
}

struct Rig {
    a: Arc<Assistant>,
    phone: Arc<Phone>,
    rx: std::sync::mpsc::Receiver<(u64, Event)>,
    seen: Seen,
    _rt: tokio::runtime::Runtime,
}

impl Rig {
    fn new(scripts: Vec<(u64, Vec<Value>)>) -> Rig {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (base_url, seen) = server(&rt, scripts);
        let (tx, rx) = std::sync::mpsc::channel();
        let phone = Arc::new(Phone(Default::default()));
        let s = AiSettings { anthropic: false, base_url, model: "m".into(), api_key: "k".into() };
        Rig { a: Assistant::new(s, phone.clone(), Arc::new(Log(Mutex::new(tx)))), phone, rx, seen, _rt: rt }
    }

    /// Events up to and including the end of a turn.
    fn turn(&self) -> Vec<(u64, Event)> {
        let mut v = vec![];
        loop {
            let e = self.rx.recv_timeout(Duration::from_secs(10)).expect("turn never ended");
            let end = matches!(e.1, Event::Done | Event::Failed { .. });
            v.push(e);
            if end {
                return v;
            }
        }
    }

    fn last_message(&self) -> String {
        let s = self.seen.lock().unwrap();
        s.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string()
    }
}

fn say(t: &str) -> Value {
    json!({"content": t})
}
fn sentence(t: &str) -> Event {
    Event::Sentence { text: t.into() }
}

#[test]
fn a_tool_runs_on_the_phone_and_the_reply_arrives_in_sentences() {
    let long = "Maps ".repeat(60); // long arguments must still be described properly
    let r = Rig::new(vec![
        (0, vec![json!({"tool_calls": [{"index": 0, "id": "c", "function": {"name": "open_app", "arguments": json!({"name": "Maps", "x": long}).to_string()}}]})]),
        (0, vec![say("Maps is op"), say("en. Where "), say("to?")]),
    ]);
    let t = r.a.ask("open maps".into());
    let evs: Vec<Event> = r.turn().into_iter().map(|(n, e)| { assert_eq!(n, t); e }).collect();
    assert_eq!(evs, [Event::Thinking, Event::Activity { text: "Opening Maps".into() }, sentence("Maps is open."), sentence("Where to?"), Event::Done]);
    assert!(r.phone.0.lock().unwrap()[0].starts_with("open_app "));
    let seen = r.seen.lock().unwrap();
    assert!(!seen[0]["tools"].to_string().contains("run_shell"));
    assert!(seen[1].to_string().contains("opened Maps"));
}

#[test]
fn a_new_request_silences_the_old_one_and_carries_its_context() {
    let r = Rig::new(vec![(1500, vec![say("Too late.")]), (0, vec![say("Sure.")])]);
    r.a.ask("tell me a story".into());
    std::thread::sleep(Duration::from_millis(300));
    let second = r.a.ask("make it short".into());
    let evs = r.turn();
    assert!(!evs.iter().any(|(_, e)| *e == sentence("Too late.")));
    assert_eq!(evs.last().unwrap(), &(second, Event::Done));
    let m = r.last_message();
    assert!(m.contains("tell me a story") && m.ends_with("make it short"), "{m}");
}

#[test]
fn interrupting_the_spoken_reply_says_how_much_was_heard() {
    let r = Rig::new(vec![(0, vec![say("One. Two. Three.")])]);
    r.a.ask("count".into());
    r.turn();
    r.a.interrupt("One.".into(), false);
    r.a.ask("wait".into());
    r.turn();
    assert!(r.last_message().contains("They had heard you say: \"One.\""));
}

#[test]
fn a_reply_heard_to_the_end_leaves_no_note_and_reset_forgets() {
    let r = Rig::new(vec![(0, vec![say("Hi.")])]);
    r.a.ask("hello".into());
    r.turn();
    r.a.ask("again".into());
    r.turn();
    assert_eq!(r.last_message(), "again");
    r.a.reset();
    std::thread::sleep(Duration::from_millis(100));
    r.a.ask("fresh".into());
    r.turn();
    assert_eq!(r.seen.lock().unwrap().last().unwrap()["messages"].as_array().unwrap().len(), 2); // system + user
}

#[test]
fn errors_are_plain_words() {
    assert!(plain_error("401 Unauthorized: {}").contains("API key"));
    assert!(plain_error("could not reach https://x: dns").contains("internet"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base_url = format!("http://{}", l.local_addr().unwrap());
    drop(l); // nothing listens here now
    let (tx, rx) = std::sync::mpsc::channel();
    let s = AiSettings { anthropic: true, base_url, model: "m".into(), api_key: String::new() };
    let a = Assistant::new(s, Arc::new(Phone(Default::default())), Arc::new(Log(Mutex::new(tx))));
    a.ask("hi".into());
    let evs: Vec<_> = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok()).take(2).collect();
    assert!(matches!(&evs[1].1, Event::Failed { message } if message.contains("internet")));
}
