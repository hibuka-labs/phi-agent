//! Lost-children record (design: notes/design/child-exit-loss.md).
//!
//! In-flight sub-agents die with the process and can never report. The exit
//! path writes one record per lost child here **before** the kill; the next
//! resume discloses them as one synthetic message so neither the agent nor
//! the user waits on a report that can no longer arrive. No guessing, no
//! backfill: a session without this file discloses nothing (the records only
//! exist because an exit observed real losses).
//!
//! P1: each record may carry a `residual` — the child's work trail as the
//! parent observed it — so the disclosure says what the child was doing,
//! not only that it died.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use agent_base::ChatMessage;

/// Per-child residual budget inside a record (design §3.1: ≤4KB). The
/// disclosure is a message, not a transcript dump.
pub const RESIDUAL_MAX_CHARS: usize = 4 * 1024;

/// One sub-agent that died at exit without reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostChild {
    /// The agent path the parent spawned (`root/name`).
    pub name: String,
    /// Last observed status. P0 captures the in-flight set only (`running`).
    pub status: String,
    /// Tool calls observed before the exit.
    pub tool_calls: usize,
    /// P1 residual: the work trail summary (what it was doing), bounded at
    /// [`RESIDUAL_MAX_CHARS`] by the capture side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residual: Option<String>,
}

/// `lost_children.jsonl` — one JSON record per line, appended across exits.
pub fn lost_children_path(session_dir: &Path) -> PathBuf {
    session_dir.join("lost_children.jsonl")
}

fn consumed_path(session_dir: &Path) -> PathBuf {
    session_dir.join("lost_children.jsonl.consumed")
}

/// Append one record per child. The exit path calls this before the kill
/// (record before the kill — capture must not race teardown).
pub fn write_lost_children(session_dir: &Path, children: &[LostChild]) -> std::io::Result<()> {
    if children.is_empty() {
        return Ok(());
    }
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lost_children_path(session_dir))?;
    for child in children {
        let line = serde_json::to_string(child)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        writeln!(f, "{line}")?;
    }
    Ok(())
}

/// Read every record once (the last occurrence per name wins), then retire
/// the file to `.consumed` so a second resume never repeats the disclosure.
/// `None` when the file is absent, already consumed, or held no usable line.
pub fn take_lost_children(session_dir: &Path) -> Option<Vec<LostChild>> {
    let text = fs::read_to_string(lost_children_path(session_dir)).ok()?;
    let mut by_name: Vec<LostChild> = Vec::new();
    for line in text.lines() {
        if let Ok(child) = serde_json::from_str::<LostChild>(line) {
            match by_name.iter_mut().find(|c| c.name == child.name) {
                Some(slot) => *slot = child,
                None => by_name.push(child),
            }
        }
    }
    let _ = fs::rename(lost_children_path(session_dir), consumed_path(session_dir));
    if by_name.is_empty() {
        None
    } else {
        Some(by_name)
    }
}

/// The notice body (design §3.3). Wording pinned by test: it says "never
/// reported" and never "done" — a lost child must not read as finished.
/// Residual text is quoted work content (marked `residual:`), not the frame.
pub fn disclosure_notice(children: &[LostChild]) -> String {
    let mut notice = format!(
        "[System notice] {} sub-agent(s) from a previous run never reported (killed at exit):\n",
        children.len()
    );
    for child in children {
        notice.push_str(&format!(
            "- {} (was {}, {} tool calls)\n",
            child.name, child.status, child.tool_calls
        ));
        if let Some(residual) = &child.residual {
            // Indent continuations so the residual reads as one block quote.
            for (i, line) in residual.lines().enumerate() {
                if i == 0 {
                    notice.push_str(&format!("  residual: {line}\n"));
                } else {
                    notice.push_str(&format!("  {line}\n"));
                }
            }
        }
    }
    notice.push_str(
        "Do not wait for them: their reports can no longer arrive. Work from what already exists here, or re-dispatch.",
    );
    notice
}

/// The disclosure message to append to restored history — synthetic (machine
/// words never sit in the user's seat). `None` when nothing was lost.
pub fn disclosure_message(session_dir: &Path) -> Option<ChatMessage> {
    let children = take_lost_children(session_dir)?;
    Some(ChatMessage::user_synthetic(disclosure_notice(&children)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(name: &str, tool_calls: usize) -> LostChild {
        LostChild {
            name: name.to_string(),
            status: "running".to_string(),
            tool_calls,
            residual: None,
        }
    }

    #[test]
    fn exit_records_every_child_and_resume_discloses_them_once() {
        // Cards: exit record / resume disclosure / idempotent consume (design §5).
        let dir = tempfile::tempdir().unwrap();
        write_lost_children(dir.path(), &[child("root/a", 3), child("root/b", 7)]).unwrap();
        let msg = disclosure_message(dir.path()).expect("the losses are disclosed once");
        let ChatMessage::User { content, synthetic, .. } = &msg else {
            panic!("the disclosure must take a user-seat message");
        };
        assert!(*synthetic, "machine words must carry the synthetic flag");
        assert!(content.contains("2 sub-agent(s)"), "{content}");
        assert!(content.contains("- root/a (was running, 3 tool calls)"), "{content}");
        assert!(content.contains("- root/b (was running, 7 tool calls)"), "{content}");
        assert!(
            disclosure_message(dir.path()).is_none(),
            "a second resume must not repeat the disclosure"
        );
    }

    #[test]
    fn a_session_without_records_discloses_nothing() {
        // Card: empty disclosure for old sessions — no guessing, no backfill.
        let dir = tempfile::tempdir().unwrap();
        assert!(disclosure_message(dir.path()).is_none());
    }

    #[test]
    fn empty_writes_leave_no_record() {
        let dir = tempfile::tempdir().unwrap();
        write_lost_children(dir.path(), &[]).unwrap();
        assert!(take_lost_children(dir.path()).is_none());
    }

    #[test]
    fn repeated_exits_keep_the_last_record_per_name() {
        let dir = tempfile::tempdir().unwrap();
        write_lost_children(dir.path(), &[child("root/a", 1)]).unwrap();
        write_lost_children(dir.path(), &[child("root/a", 2), child("root/b", 3)]).unwrap();
        let got = take_lost_children(dir.path()).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got.iter().find(|c| c.name == "root/a").map(|c| c.tool_calls),
            Some(2),
            "the last occurrence per name wins"
        );
    }

    #[test]
    fn the_notice_never_reads_as_finished() {
        // Pit #2: the frame must not read as done (residual quotes are work
        // content under the residual: marker — the frame is what this pins).
        let notice = disclosure_notice(&[child("root/a", 1)]);
        assert!(notice.contains("never reported"), "{notice}");
        assert!(!notice.contains("done"), "{notice}");
    }

    #[test]
    fn residuals_ride_the_disclosure_as_quoted_work() {
        // P1: the disclosure says what the child was doing, not only that it
        // died. Multi-line residuals stay one indented block.
        let mut c = child("root/a", 5);
        c.residual = Some("Read: code-intel/src/lib.rs\nBash: cargo test".to_string());
        let notice = disclosure_notice(&[c]);
        assert!(notice.contains("  residual: Read: code-intel/src/lib.rs"), "{notice}");
        assert!(notice.contains("  Bash: cargo test"), "{notice}");
    }

    #[test]
    fn residual_round_trips_and_old_records_still_parse() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = child("root/a", 5);
        c.residual = Some("was reading lsp/".to_string());
        write_lost_children(dir.path(), &[c]).unwrap();
        let got = take_lost_children(dir.path()).unwrap();
        assert_eq!(got[0].residual.as_deref(), Some("was reading lsp/"));
        // A P0-era record (no residual field) must still parse.
        std::fs::write(
            lost_children_path(dir.path()),
            "{\"name\":\"root/b\",\"status\":\"running\",\"tool_calls\":2}\n",
        )
        .unwrap();
        let got = take_lost_children(dir.path()).unwrap();
        assert_eq!(got[0].residual, None);
    }
}
