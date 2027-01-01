//! Event log: serialize turn events to JSONL files.
//!
//! Provides event persistence integrated with SessionContext,
//! shared across CLI, Web, and other consumers.
//!
//! Note: `save_turn_log` performs synchronous file I/O. Consumers should
//! call it via `tokio::task::spawn_blocking` in async contexts to avoid
//! blocking the runtime.

use std::io::Write;

use agent_base::{AgentResult, RuntimeEvent, UserEvent};

use crate::session::SessionContext;

/// Save all events from a turn to a JSONL file.
///
/// Performs synchronous file I/O. Callers should invoke this via
/// `tokio::task::spawn_blocking`.
/// The full per-turn JSONL body [`save_turn_log`] writes — so the async
/// journal can stream it without the caller blocking on fsync.
pub fn turn_log_body(turn: u32, events: &[RuntimeEvent], user_input: &str) -> String {
    let meta = serde_json::json!({
        "turn": turn,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "user_input": user_input,
    });
    let mut body = String::new();
    body.push_str(&serde_json::to_string(&meta).unwrap_or_default());
    body.push('\n');
    for event in events {
        if matches!(event, RuntimeEvent::IntegrityDiscard { .. }) {
            // rare: handled by the sync path (writes its own artifact)
            continue;
        }
        body.push_str(&event_to_jsonl(event));
        body.push('\n');
    }
    body.push_str(&serde_json::to_string(&serde_json::json!({"type": "turn_end", "turn": turn})).unwrap_or_default());
    body
}

/// Save all events from a turn to a JSONL file (synchronous; prefer
/// [`turn_log_body`] + the async journal in hot paths).
pub fn save_turn_log(
    session_ctx: &SessionContext,
    turn: u32,
    events: &[RuntimeEvent],
    user_input: &str,
) -> AgentResult<()> {
    let turn_path = session_ctx.turn_path(turn as usize);
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&turn_path)?;

    let meta = serde_json::json!({
        "turn": turn,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "user_input": user_input,
    });
    writeln!(file, "{}", serde_json::to_string(&meta)?)?;

    for event in events {
        let line = event_to_jsonl(event);
        writeln!(file, "{}", line)?;
        // A discarded (corrupt) round is filed whole under the session's
        // `integrity/` directory — the raw evidence lives on disk, not just
        // as a log line that says "something was truncated".
        if matches!(event, RuntimeEvent::IntegrityDiscard { .. }) {
            write_integrity_artifact(session_ctx, event)?;
        }
    }

    writeln!(file, "{}", serde_json::to_string(&serde_json::json!({"type": "turn_end", "turn": turn}))?)?;

    file.flush()?;

    Ok(())
}

/// Write one discarded (corrupt) response into `<session>/integrity/`.
///
/// The full copy is the point: when a session shows a truncated tool call,
/// the evidence (raw arguments, structural facts, the text the round
/// carried) is on disk instead of being reconstructed from a log line.
fn write_integrity_artifact(session_ctx: &SessionContext, event: &RuntimeEvent) -> AgentResult<()> {
    let RuntimeEvent::IntegrityDiscard {
        turn,
        retries_in_round,
        invalid_args,
        orphan_args_bytes,
        tool_calls,
        text,
        ..
    } = event
    else {
        return Ok(());
    };
    let dir = session_ctx.session_dir.join("integrity");
    std::fs::create_dir_all(&dir)?;
    // One file per discard: the round counter makes it unique (a turn may
    // discard more than once when the retry comes back damaged too).
    let path = dir.join(format!("turn-{turn:03}-r{retries_in_round}.json"));
    let body = serde_json::json!({
        "turn": turn,
        "retries_in_round": retries_in_round,
        "invalid_args": invalid_args,
        "orphan_args_bytes": orphan_args_bytes,
        "tool_calls": tool_calls,
        "text": text,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&body)?)?;
    Ok(())
}

/// Convert a RuntimeEvent to a JSON Value (shared by event_log and render).
pub fn event_to_value(event: &RuntimeEvent) -> serde_json::Value {
    let mut value = match event {
        RuntimeEvent::ThoughtDelta { text, .. } => {
            serde_json::json!({"type": "thought_delta", "text": text})
        },
        RuntimeEvent::TextDelta { text, .. } => {
            serde_json::json!({"type": "text_delta", "text": text})
        },
        RuntimeEvent::ActionDraft { name, args_len, count, .. } => {
            // Progress on a call still being streamed in — recorded (not
            // rendered) so the turn log can explain a silent window.
            serde_json::json!({"type": "tool_call_draft", "tool": name, "args_len": args_len, "count": count})
        },
        RuntimeEvent::ActionStarted { tool_name, args_json, at_ms, .. } => {
            let args: serde_json::Value = serde_json::from_str(args_json).unwrap_or(serde_json::Value::Null);
            let mut value = serde_json::json!({"type": "tool_call_started", "tool": tool_name, "args": args});
            let args = value["args"].clone();
            for (key, field) in purpose_audit_fields(&args) {
                value[key] = field;
            }
            if let Some(ms) = at_ms {
                value["timestamp"] = ts_rfc3339(*ms);
            }
            value
        },
        RuntimeEvent::ActionFinished { tool_name, summary, denied, at_ms, duration_ms, status, .. } => {
            let mut value = serde_json::json!({"type": "tool_call_finished", "tool": tool_name, "summary": summary, "denied": denied});
            if let Some(ms) = at_ms {
                value["timestamp"] = ts_rfc3339(*ms);
            }
            if let Some(ms) = duration_ms {
                value["duration_ms"] = serde_json::json!(ms);
            }
            if let Some(s) = status {
                value["status"] = serde_json::Value::String(s.clone());
            }
            value
        },
        RuntimeEvent::AwaitingApproval { request, .. } => {
            serde_json::json!({"type": "approval_request", "title": request.title, "message": request.message})
        },
        RuntimeEvent::PlanUpdated { explanation, plan, .. } => {
            serde_json::json!({"type": "plan_updated", "explanation": explanation, "plan": plan})
        },
        RuntimeEvent::UserEvent { event: UserEvent::Structured { event_type, data }, .. } => {
            serde_json::json!({"type": "user_event", "event_type": event_type, "data": data})
        },
        RuntimeEvent::UserEvent { .. } => serde_json::json!({"type": "other"}),
        RuntimeEvent::IntegrityDiscard {
            turn,
            retries_in_round,
            invalid_args,
            orphan_args_bytes,
            tool_calls,
            text,
            ..
        } => {
            // The discarded response, kept whole — the evidence for "the
            // provider cut this call's arguments off".
            serde_json::json!({
                "type": "integrity_discard",
                "turn": turn,
                "retries_in_round": retries_in_round,
                "invalid_args": invalid_args,
                "orphan_args_bytes": orphan_args_bytes,
                "tool_calls": tool_calls,
                "text": text,
            })
        },
        RuntimeEvent::RunCancelled { .. } => serde_json::json!({"type": "run_cancelled"}),
        RuntimeEvent::RunFinished { .. } => serde_json::json!({"type": "run_finished"}),
        RuntimeEvent::Checkpoint { .. } => serde_json::json!({"type": "checkpoint"}),
    };
    if let Some(agent_id) = event.agent_id() {
        value["agent_id"] = serde_json::json!(agent_id);
    }
    value
}

/// Convert a RuntimeEvent to a JSONL line.
pub fn event_to_jsonl(event: &RuntimeEvent) -> String {
    let value = event_to_value(event);
    serde_json::to_string(&value).unwrap_or_else(|_| r#"{"type":"serialize_error"}"#.to_string())
}

/// The audit keeps the first 200 chars of a declared purpose (C 域 §3.1 §2):
/// the hard cap is audit-side, execution is never blocked and the args
/// history is never rewritten (改写即造假).
const PURPOSE_AUDIT_MAX_CHARS: usize = 200;

/// Purpose audit fields for one tool call: the trimmed declaration plus
/// honest flags — `purpose_missing` when there is no usable purpose,
/// `purpose_overlong` when the declaration was cut. Only non-empty strings
/// count as declared. The label is read where the tool keeps it: the
/// call-level `purpose`, else the first cell's `purpose` (code_cell's merged
/// face, `intent` as its legacy alias) — the audit follows the label, not its
/// slot.
/// Unix ms → RFC 3339 for the turn log's `timestamp` key (the meta line's
/// vocabulary).
fn ts_rfc3339(ms: u64) -> serde_json::Value {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|t| serde_json::Value::String(t.to_rfc3339()))
        .unwrap_or(serde_json::Value::Null)
}

fn purpose_audit_fields(args: &serde_json::Value) -> Vec<(String, serde_json::Value)> {
    let declared = args.get("purpose").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty()).or_else(|| {
        let first = args.get("cells")?.as_array()?.first()?;
        ["purpose", "intent"]
            .iter()
            .find_map(|key| first.get(*key).and_then(serde_json::Value::as_str))
            .filter(|s| !s.is_empty())
    });
    match declared {
        Some(purpose) => {
            let overlong = purpose.chars().count() > PURPOSE_AUDIT_MAX_CHARS;
            let trimmed: String = purpose.chars().take(PURPOSE_AUDIT_MAX_CHARS).collect();
            let mut fields = vec![("purpose".to_string(), serde_json::Value::String(trimmed))];
            if overlong {
                fields.push(("purpose_overlong".to_string(), serde_json::Value::Bool(true)));
            }
            fields
        },
        None => vec![
            ("purpose".to_string(), serde_json::Value::Null),
            ("purpose_missing".to_string(), serde_json::Value::Bool(true)),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_base::{SessionId, UserEvent};
    use tempfile::TempDir;

    fn session_id() -> SessionId {
        SessionId { id: 1, external_id: None }
    }

    // ── event_to_value tests ──

    #[test]
    fn test_event_to_value_text_delta() {
        let v = event_to_value(&RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "hello".into(),
            agent_id: None,
            trace_id: None,
        });
        assert_eq!(v["type"], "text_delta");
        assert_eq!(v["text"], "hello");
    }

    #[test]
    fn test_event_to_value_thought_delta() {
        let v = event_to_value(&RuntimeEvent::ThoughtDelta {
            session_id: session_id(),
            text: "thinking".into(),
            agent_id: None,
            trace_id: None,
        });
        assert_eq!(v["type"], "thought_delta");
    }

    #[test]
    fn test_event_to_value_tool_call_started() {
        let v = event_to_value(&RuntimeEvent::ActionStarted {
            session_id: session_id(),
            tool_name: "shell".into(),
            args_json: r#"{"cmd":"ls"}"#.into(),
            agent_id: None,
            trace_id: None,
            at_ms: None,
        });
        assert_eq!(v["type"], "tool_call_started");
        assert_eq!(v["tool"], "shell");
        assert_eq!(v["args"]["cmd"], "ls");
    }

    // ── purpose audit field (C 域 §3.1) ──

    #[test]
    fn tool_call_started_records_the_purpose_field() {
        let v = event_to_value(&RuntimeEvent::ActionStarted {
            session_id: session_id(),
            tool_name: "edit_file".into(),
            args_json: r#"{"path":"a.rs","purpose":"fix the typo"}"#.into(),
            agent_id: None,
            trace_id: None,
            at_ms: None,
        });
        assert_eq!(v["purpose"], "fix the typo");
        assert!(
            v.get("purpose_missing").is_none() && v.get("purpose_overlong").is_none(),
            "a clean purpose carries no flags: {v}"
        );
    }

    #[test]
    fn tool_call_started_flags_a_missing_purpose() {
        for args_json in [r#"{"path":"a.rs"}"#, r#"{"purpose":""}"#, r#"{"purpose":7}"#] {
            let v = event_to_value(&RuntimeEvent::ActionStarted {
                session_id: session_id(),
                tool_name: "edit_file".into(),
                args_json: args_json.into(),
                agent_id: None,
                trace_id: None,
                at_ms: None,
            });
            assert_eq!(v["purpose_missing"], true, "{args_json} must flag missing");
            assert_eq!(v["purpose"], serde_json::Value::Null);
        }
    }

    #[test]
    fn tool_call_started_reads_the_purpose_off_a_code_cell() {
        // code_cell's face moved the label into the cell (2026-12-18 merge to
        // one vocabulary): the audit reads the first cell's purpose — and the
        // legacy `intent` key — instead of crying missing over a declared step.
        for args_json in [
            r#"{"cells":[{"purpose":"extract the timeline","code":"import csv"}]}"#,
            r#"{"cells":[{"intent":"extract the timeline","code":"import csv"}]}"#,
        ] {
            let v = event_to_value(&RuntimeEvent::ActionStarted {
                session_id: session_id(),
                tool_name: "code_cell".into(),
                args_json: args_json.into(),
                agent_id: None,
                trace_id: None,
                at_ms: None,
            });
            assert_eq!(v["purpose"], "extract the timeline", "{args_json}");
            assert!(v.get("purpose_missing").is_none(), "{args_json}: {v}");
        }
    }

    #[test]
    fn tool_call_started_truncates_an_overlong_purpose_but_keeps_history() {
        let long = "字".repeat(300);
        let args_json = format!(r#"{{"purpose":"{long}"}}"#);
        let v = event_to_value(&RuntimeEvent::ActionStarted {
            session_id: session_id(),
            tool_name: "write_file".into(),
            args_json: args_json.clone(),
            agent_id: None,
            trace_id: None,
            at_ms: None,
        });
        assert_eq!(v["purpose"].as_str().unwrap().chars().count(), 200, "the audit field stores the first 200 chars");
        assert_eq!(v["purpose_overlong"], true);
        // The model's own history is not rewritten — the full purpose stays
        // in args (改写即造假).
        assert_eq!(v["args"]["purpose"].as_str().unwrap().chars().count(), 300, "args must keep the full purpose");
    }

    #[test]
    fn tool_events_serialize_timing() {
        let started = RuntimeEvent::ActionStarted {
            session_id: session_id(),
            tool_name: "code_cell".into(),
            args_json: "{}".into(),
            agent_id: None,
            trace_id: None,
            at_ms: Some(1_798_765_272_232),
        };
        let v = event_to_value(&started);
        assert!(v["timestamp"].as_str().unwrap().starts_with("2027-01-01"), "{v}");

        let finished = RuntimeEvent::ActionFinished {
            session_id: session_id(),
            tool_name: "code_cell".into(),
            summary: "done".into(),
            agent_id: None,
            trace_id: None,
            denied: false,
            details: None,
            at_ms: Some(1_798_765_272_999),
            duration_ms: Some(767),
            status: Some("ok".into()),
        };
        let v = event_to_value(&finished);
        assert_eq!(v["duration_ms"], 767);
        assert_eq!(v["status"], "ok");
        assert!(v["timestamp"].as_str().is_some());
    }

    #[test]
    fn test_event_to_value_tool_call_finished() {
        let v = event_to_value(&RuntimeEvent::ActionFinished {
            session_id: session_id(),
            tool_name: "shell".into(),
            summary: "done".into(),
            agent_id: None,
            trace_id: None,
            denied: false,
            details: None,
            at_ms: None,
            duration_ms: None,
            status: None,
        });
        assert_eq!(v["type"], "tool_call_finished");
        assert_eq!(v["summary"], "done");
        assert_eq!(v["denied"], false);
    }

    #[test]
    fn test_event_to_value_run_finished() {
        let v = event_to_value(&RuntimeEvent::RunFinished { session_id: session_id(), agent_id: None, trace_id: None });
        assert_eq!(v["type"], "run_finished");
    }

    #[test]
    fn test_event_to_value_run_cancelled() {
        let v =
            event_to_value(&RuntimeEvent::RunCancelled { session_id: session_id(), agent_id: None, trace_id: None });
        assert_eq!(v["type"], "run_cancelled");
    }

    #[test]
    fn test_event_to_value_user_event_other() {
        let v = event_to_value(&RuntimeEvent::UserEvent {
            session_id: session_id(),
            event: UserEvent::Progress { text: "loading".into() },
            agent_id: None,
            trace_id: None,
        });
        assert_eq!(v["type"], "other");
    }

    #[test]
    fn test_event_to_value_user_event_structured() {
        let v = event_to_value(&RuntimeEvent::UserEvent {
            session_id: session_id(),
            event: UserEvent::Structured { event_type: "custom".into(), data: serde_json::json!({"key": "value"}) },
            agent_id: None,
            trace_id: None,
        });
        assert_eq!(v["type"], "user_event");
        assert_eq!(v["event_type"], "custom");
    }

    // ── event_to_jsonl tests ──

    #[test]
    fn test_event_to_jsonl_returns_valid_json() {
        let line = event_to_jsonl(&RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "hello".into(),
            agent_id: None,
            trace_id: None,
        });
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "text_delta");
    }

    #[test]
    fn test_event_to_jsonl_all_variants_valid() {
        let events: Vec<RuntimeEvent> = vec![
            RuntimeEvent::TextDelta { session_id: session_id(), text: "t".into(), agent_id: None, trace_id: None },
            RuntimeEvent::ThoughtDelta { session_id: session_id(), text: "t".into(), agent_id: None, trace_id: None },
            RuntimeEvent::ActionStarted {
                session_id: session_id(),
                tool_name: "t".into(),
                args_json: "{}".into(),
                agent_id: None,
                trace_id: None,
                at_ms: None,
            },
            RuntimeEvent::ActionFinished {
                session_id: session_id(),
                tool_name: "t".into(),
                summary: "s".into(),
                agent_id: None,
                trace_id: None,
                denied: false,
                details: None,
                at_ms: None,
                duration_ms: None,
                status: None,
            },
            RuntimeEvent::RunFinished { session_id: session_id(), agent_id: None, trace_id: None },
            RuntimeEvent::RunCancelled { session_id: session_id(), agent_id: None, trace_id: None },
            RuntimeEvent::UserEvent {
                session_id: session_id(),
                event: UserEvent::Progress { text: "t".into() },
                agent_id: None,
                trace_id: None,
            },
        ];
        for e in &events {
            let line = event_to_jsonl(e);
            assert!(serde_json::from_str::<serde_json::Value>(&line).is_ok(), "Failed to parse JSONL for event");
        }
    }

    // ── save_turn_log tests ──

    fn make_session_ctx(tmp: &TempDir) -> SessionContext {
        crate::session::resolve_session(Some("test-session"), tmp.path()).unwrap()
    }

    /// A discarded (corrupt) round is kept whole: the session's `integrity/`
    /// directory holds the raw response, and the turn log points at it.
    #[test]
    fn integrity_discard_is_filed_and_referenced() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events = vec![RuntimeEvent::IntegrityDiscard {
            session_id: session_id(),
            turn: 3,
            retries_in_round: 0,
            invalid_args: 1,
            orphan_args_bytes: 17,
            tool_calls: vec![serde_json::json!({
                "function": { "name": "execute_command", "arguments": "{\"command\":\"pwd\"" }
            })],
            text: String::new(),
        }];
        save_turn_log(&ctx, 3, &events, "do it").unwrap();

        let integrity_dir = ctx.session_dir.join("integrity");
        let files: Vec<_> = std::fs::read_dir(&integrity_dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "one artifact per discard");
        let body: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(files[0].path()).unwrap()).unwrap();
        assert_eq!(body["turn"], 3);
        assert_eq!(body["invalid_args"], 1);
        assert_eq!(body["orphan_args_bytes"], 17);
        assert_eq!(body["tool_calls"][0]["function"]["arguments"], "{\"command\":\"pwd\"");

        let log = std::fs::read_to_string(ctx.turn_path(3)).unwrap();
        assert!(log.contains("integrity_discard"), "{log}");
    }

    #[test]
    fn test_save_turn_log_creates_file() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events = vec![RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "hello".into(),
            agent_id: None,
            trace_id: None,
        }];
        save_turn_log(&ctx, 1, &events, "test input").unwrap();
        let path = ctx.turn_path(1);
        assert!(path.exists());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.is_empty());
    }

    #[test]
    fn test_save_turn_log_contains_metadata() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events = vec![RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "hello".into(),
            agent_id: None,
            trace_id: None,
        }];
        save_turn_log(&ctx, 1, &events, "my input").unwrap();
        let content = std::fs::read_to_string(ctx.turn_path(1)).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["turn"], 1);
        assert_eq!(first["user_input"], "my input");
        assert!(first["timestamp"].as_str().is_some());
    }

    #[test]
    fn test_save_turn_log_contains_events() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events = vec![
            RuntimeEvent::TextDelta { session_id: session_id(), text: "hello".into(), agent_id: None, trace_id: None },
            RuntimeEvent::RunFinished { session_id: session_id(), agent_id: None, trace_id: None },
        ];
        save_turn_log(&ctx, 1, &events, "input").unwrap();
        let content = std::fs::read_to_string(ctx.turn_path(1)).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        // Line 0: metadata, Line 1: text_delta, Line 2: run_finished, Line 3: turn_end
        assert!(lines.len() >= 4);
        let line1: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(line1["type"], "text_delta");
        let line2: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(line2["type"], "run_finished");
    }

    #[test]
    fn test_save_turn_log_contains_turn_end_marker() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events = vec![RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "hello".into(),
            agent_id: None,
            trace_id: None,
        }];
        save_turn_log(&ctx, 1, &events, "input").unwrap();
        let content = std::fs::read_to_string(ctx.turn_path(1)).unwrap();
        let last_line = content.lines().last().unwrap();
        let v: serde_json::Value = serde_json::from_str(last_line).unwrap();
        assert_eq!(v["type"], "turn_end");
        assert_eq!(v["turn"], 1);
    }

    #[test]
    fn test_save_turn_log_appends() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        let events1 = vec![RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "turn1".into(),
            agent_id: None,
            trace_id: None,
        }];
        let events2 = vec![RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "turn2".into(),
            agent_id: None,
            trace_id: None,
        }];
        save_turn_log(&ctx, 1, &events1, "input1").unwrap();
        save_turn_log(&ctx, 1, &events2, "input2").unwrap();
        let content = std::fs::read_to_string(ctx.turn_path(1)).unwrap();
        assert!(content.contains("turn1"));
        assert!(content.contains("turn2"));
        // Should have two turn_end markers
        let turn_end_count = content.lines().filter(|l| l.contains("turn_end")).count();
        assert_eq!(turn_end_count, 2);
    }

    #[test]
    fn test_save_turn_log_empty_events() {
        let tmp = TempDir::new().unwrap();
        let ctx = make_session_ctx(&tmp);
        save_turn_log(&ctx, 1, &[], "no events").unwrap();
        let content = std::fs::read_to_string(ctx.turn_path(1)).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        // metadata header + turn_end marker
        assert_eq!(lines.len(), 2);
        let last: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(last["type"], "turn_end");
        assert_eq!(last["turn"], 1);
    }

    // ── agent_id serialization tests ──

    #[test]
    fn test_event_to_value_attaches_agent_id() {
        let v = event_to_value(&RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "result".into(),
            agent_id: Some("root/searcher".into()),
            trace_id: None,
        });
        assert_eq!(v["type"], "text_delta");
        assert_eq!(v["text"], "result");
        assert_eq!(v["agent_id"], "root/searcher");
    }

    #[test]
    fn test_event_to_value_omits_agent_id_when_none() {
        let v = event_to_value(&RuntimeEvent::TextDelta {
            session_id: session_id(),
            text: "result".into(),
            agent_id: None,
            trace_id: None,
        });
        assert_eq!(v["type"], "text_delta");
        assert!(v.get("agent_id").is_none());
    }
}
