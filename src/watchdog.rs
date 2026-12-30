//! The long-run watchdog's Note/Wake dispatch (watchdog-focus §7) — the bg-
//! wake sibling seam: the delivery half of the watchdog.
//!
//! The kernel's eye emits events (`WatchdogEvent`) on its lazy tick; this
//! service turns them into user-facing comment lines (the `⚙` transcript
//! rows) and agent wakes (a synthetic run on the `bg_wake` delivery seam).
//! The judge (a `Focus` on the product's lite tier) runs exactly once per
//! cadence-gate-passing batch, off the pump's thread — the pump never blocks
//! on an LLM call (铁律 3).
//!
//! Delivery policy:
//!
//! - **Notes mode** (the shipped default): every outcome is a comment line.
//!   The agent is never woken by the watchdog — the bottom line ("finished /
//!   dead always wakes") lives in `bg_wake` and is untouched by this module
//!   (铁律 2).
//! - **Wake mode**: a wake-strict `Wake` verdict (or the code-level stuck
//!   rule) becomes ONE synthetic run — held while a turn is in flight (the
//!   mid-turn injection rule) and merged across items arriving together
//!   (§8 pit #9).
//! - **Off**: nothing arms in the kernel; `submit` is a no-op belt.
//!
//! Copy discipline: the wake's synthetic input is model-facing and keeps the
//! "background command" vocabulary (no internal bookkeeping words); the
//! comment lines are user-facing. All of it ASCII punctuation (it lands in
//! the TUI grid).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_works::focus::{JudgeContext, JudgeReport, JudgeVerdict, WatchdogJudge};
use phi_kernel_tools::background_shell::BackgroundTaskRegistry;
use phi_kernel_tools::watchdog::{JudgeBatch, WatchdogEvent, WatchdogFeedback};

/// Which deliveries the watchdog may produce (config `off`/`notes`/`wake`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WatchdogMode {
    /// Global kill switch (the kernel never arms either).
    Off,
    /// Comment lines only — the agent is never woken (shipped default).
    #[default]
    Notes,
    /// Comment lines plus wake-strict agent wakes.
    Wake,
}

/// One wake candidate awaiting delivery (merged with its window siblings).
#[derive(Debug, Clone)]
struct WakeItem {
    /// The one-item notice (user-facing).
    notice: String,
    /// The listing body for the synthetic input (model-facing).
    body: String,
}

/// The dispatch service. Cheap to clone (everything shared behind `Arc`);
/// judge jobs run on spawned tasks and push their outcomes into the shared
/// queues.
#[derive(Clone, Debug)]
pub struct WatchdogService {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    judge: WatchdogJudge,
    mode: WatchdogMode,
    registry: Arc<BackgroundTaskRegistry>,
    notes: Mutex<VecDeque<String>>,
    wakes: Mutex<VecDeque<WakeItem>>,
}

impl WatchdogService {
    /// Bind the dispatch to its judge, delivery mode and task registry.
    pub fn new(judge: WatchdogJudge, mode: WatchdogMode, registry: Arc<BackgroundTaskRegistry>) -> Self {
        Self {
            inner: Arc::new(Inner {
                judge,
                mode,
                registry,
                notes: Mutex::new(VecDeque::new()),
                wakes: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Feed this tick's eye events in. Never blocks: a `BatchReady` spawns
    /// its judge call on the runtime (bounded by the judge's own timeout);
    /// the code-level events (`Stuck`, `FloodStop`) resolve immediately.
    pub fn submit(&self, events: Vec<WatchdogEvent>) {
        if self.inner.mode == WatchdogMode::Off {
            return;
        }
        for ev in events {
            match ev {
                WatchdogEvent::Armed { .. } => {},
                WatchdogEvent::BatchReady { task_id, batch } => self.submit_judge(task_id, batch),
                WatchdogEvent::Stuck { task_id, elapsed } => {
                    let command = self.command_of(&task_id);
                    self.inner.apply_stuck(&task_id, &command, elapsed);
                },
                WatchdogEvent::FloodStop { task_id } => {
                    // Must be visible in the log (design §5 铁律 5): a silent
                    // flood stop is exactly the unobservable failure the rule
                    // exists to prevent (smoke 20261231_00a05757).
                    tracing::info!(task_id, "watchdog: output flood — eye closed, scanning stopped");
                    let command = self.command_of(&task_id);
                    self.inner.apply_flood(&task_id, &command);
                },
            }
        }
    }

    /// Spawn one judge call. Two tasks: the inner runs the LLM call, the
    /// outer awaits it and applies the outcome — a panicking judge lands as
    /// a degraded report (badge `degraded`), never a lost delivery and never
    /// an unwind into the pump (铁律 3, §9 "panic 自降级").
    fn submit_judge(&self, task_id: String, batch: JudgeBatch) {
        let command = self.command_of(&task_id);
        let kind = batch.kind.clone();
        let elapsed = batch.elapsed;
        let ctx = JudgeContext {
            command: command.clone(),
            lines: batch.lines.clone(),
            dropped: batch.dropped,
            elapsed: format_elapsed(batch.elapsed),
            bounded: batch.bounded,
            prior: batch.prior.clone(),
        };
        let judge = self.inner.judge.clone();
        let handle = tokio::spawn(async move { judge.judge(&ctx).await });
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let report = handle.await.unwrap_or_else(|_| panic_degraded());
            tracing::info!(
                task_id = %task_id,
                kind = %kind,
                degraded = report.degraded,
                raw = %report.raw,
                "watchdog judge verdict"
            );
            inner.apply_report(&task_id, &command, &kind, elapsed, report);
        });
    }

    fn command_of(&self, task_id: &str) -> String {
        self.inner.registry.snapshot(task_id).map(|s| s.command).unwrap_or_default()
    }

    /// The pending comment lines (already templated; the caller renders them
    /// in its `⚙` row style). Drained per tick.
    pub fn take_notes(&self) -> Vec<String> {
        self.inner.notes.lock().unwrap().drain(..).collect()
    }

    /// The due wake — every pending item merged into one synthetic run
    /// (同窗合并), held while `turn_in_flight` (never injected mid-turn).
    /// Returns `(transcript_notice, synthetic_input)` like `bg_wake`.
    pub fn take_wake(&self, turn_in_flight: bool) -> Option<(String, String)> {
        if turn_in_flight {
            return None;
        }
        let items: Vec<WakeItem> = self.inner.wakes.lock().unwrap().drain(..).collect();
        if items.is_empty() {
            return None;
        }
        Some(compose_wake(&items))
    }
}

impl Inner {
    /// Map one judge report onto deliveries + eye feedback (§4.2 three-way).
    fn apply_report(&self, task_id: &str, command: &str, kind: &str, elapsed: Duration, report: JudgeReport) {
        let elapsed = format_elapsed(elapsed);
        match &report.verdict {
            JudgeVerdict::Silent => {
                // Learn-to-ignore: the kind never asks again.
                self.registry.watchdog_feedback(
                    task_id,
                    WatchdogFeedback::Silent { kind: kind.to_string(), summary: report.message.clone() },
                );
            },
            JudgeVerdict::Note(text) => {
                self.registry.watchdog_feedback(
                    task_id,
                    WatchdogFeedback::Note { text: text.clone(), degraded: report.degraded },
                );
                self.notes.lock().unwrap().push_back(note_line(command, text));
            },
            JudgeVerdict::Wake(text) => {
                // The wake's message is the eye speaking too — pin it.
                self.registry
                    .watchdog_feedback(task_id, WatchdogFeedback::Note { text: text.clone(), degraded: false });
                match self.mode {
                    WatchdogMode::Wake => {
                        self.wakes.lock().unwrap().push_back(WakeItem {
                            notice: format!("`{command}` needs attention; waking the agent"),
                            body: format!("- `{command}` (running for {elapsed}): {text}"),
                        });
                    },
                    // Notes mode: the observation lands as a comment line —
                    // the agent is never woken by the watchdog.
                    _ => self.notes.lock().unwrap().push_back(note_line(command, text)),
                }
            },
        }
    }

    /// The stuck rule's delivery (code-level, no judge): a wake in wake
    /// mode, a comment line otherwise.
    fn apply_stuck(&self, task_id: &str, command: &str, elapsed: Duration) {
        let elapsed = format_elapsed(elapsed);
        let text = "no output for a long time (possibly stuck)";
        self.registry.watchdog_feedback(task_id, WatchdogFeedback::Note { text: text.to_string(), degraded: false });
        match self.mode {
            WatchdogMode::Wake => {
                self.wakes.lock().unwrap().push_back(WakeItem {
                    notice: format!("`{command}` has gone quiet; waking the agent"),
                    body: format!("- `{command}` (running for {elapsed}, {text})"),
                });
            },
            _ => self.notes.lock().unwrap().push_back(note_line(command, text)),
        }
    }

    /// The flood stop's delivery: one comment line + the impaired badge.
    fn apply_flood(&self, task_id: &str, command: &str) {
        self.registry.watchdog_feedback(task_id, WatchdogFeedback::Impaired);
        let text = "output flood: flagging paused (too many lines)";
        self.registry.watchdog_feedback(task_id, WatchdogFeedback::Note { text: text.to_string(), degraded: false });
        self.notes.lock().unwrap().push_back(note_line(command, text));
    }
}

/// The degraded stand-in when the judge task panics (the fail-safe floor is
/// the judge's own; this is the belt under it).
fn panic_degraded() -> JudgeReport {
    JudgeReport {
        verdict: JudgeVerdict::Note("[auto] flagging hit an internal error; check the output".to_string()),
        message: String::new(),
        degraded: true,
        raw: String::new(),
    }
}

/// `{secs}s` / `{m}m{s}s` — the panel/ledger duration form.
fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 { format!("{secs}s") } else { format!("{}m{}s", secs / 60, secs % 60) }
}

/// One transcript comment line, `bg_wake` stop-note style (ASCII).
fn note_line(command: &str, text: &str) -> String {
    format!("- `{command}`: {text}")
}

/// One synthetic run from merged wake items: the notice for the transcript
/// and the bounded input for the agent. Vocabulary discipline (bg_wake 坑
/// #2): the agent reads "background command" and the command string as the
/// handle — no internal bookkeeping words ride this face.
fn compose_wake(items: &[WakeItem]) -> (String, String) {
    let n = items.len();
    let notice = if n == 1 {
        items[0].notice.clone()
    } else {
        format!("{n} background commands need attention; waking the agent")
    };
    let listing = items.iter().map(|i| i.body.clone()).collect::<Vec<_>>().join("\n");
    let input = format!(
        "[System notice] Background commands you started are hitting trouble mid-run:\n{listing}\n\n\
         Check each one now: read its output file if you need the full picture, then act \
         (fix, restart, stop it, or tell the user). Do not wait for these to finish. \
         Do not re-run them blindly."
    );
    (notice, input)
}

#[cfg(test)]
#[path = "watchdog_tests.rs"]
mod watchdog_tests;
