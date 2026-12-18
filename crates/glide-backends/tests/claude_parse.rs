use glide_backends::{BackendEvent, ClaudeParser};

fn run(fixture: &str) -> Vec<BackendEvent> {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let mut p = ClaudeParser::default();
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .flat_map(|l| p.parse_line(l))
        .collect()
}

fn text(evs: &[BackendEvent]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            BackendEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn text_turn_streams_text_then_done() {
    let evs = run("claude_text_turn.jsonl");
    assert_eq!(text(&evs), "Hello there. How are you?");
    assert!(matches!(
        evs.last(),
        Some(BackendEvent::Done { session_id: Some(_), .. })
    ));
}

#[test]
fn tool_turns_emit_tool_use_result_and_two_dones() {
    let evs = run("claude_tool_two_turns.jsonl");
    let tool = evs
        .iter()
        .find_map(|e| match e {
            BackendEvent::ToolUse { name, summary } => Some((name.clone(), summary.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(tool.0, "Read");
    assert!(tool.1.ends_with("note.txt"), "summary was {}", tool.1);
    assert!(evs.contains(&BackendEvent::ToolResult { is_error: false }));
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, BackendEvent::Done { .. }))
            .count(),
        2
    );
    assert!(text(&evs).contains("pineapple"));
}

#[test]
fn error_result_and_garbage() {
    let mut p = ClaudeParser::default();
    assert!(p.parse_line("not json").is_empty());
    let evs = p.parse_line(
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s1"}"#,
    );
    assert!(matches!(&evs[0], BackendEvent::Error { .. }));
    assert_eq!(p.session_id(), Some("s1"));
}

#[test]
fn subagent_text_is_ignored() {
    let mut p = ClaudeParser::default();
    let l = r#"{"type":"stream_event","parent_tool_use_id":"toolu_x","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hidden"}}}"#;
    assert!(p.parse_line(l).is_empty());
}
