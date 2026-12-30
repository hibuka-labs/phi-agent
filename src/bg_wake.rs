//! Background-task auto-wake: the delivery policy for finished shell tasks.
//!
//! The bg sibling of the child fan-in router (`agent-works::multi_agent::fan_in`,
//! surfaced as [`crate::ChildResultRouter`]): when a turn ends with background
//! shell tasks still running (spawned via `execute_command` with
//! `background: true`), the agent must be woken once they finish to fetch the
//! outputs via `TaskOutput` and report them. Without the wake, the user
//! stares at "done" while results pile up unread. This module owns the whole
//! delivery contract — the tracked state, the timing gates, the batch
//! composition — so headless consumers get the same guarantee a TUI does;
//! consumers only supply the registry observations and execute the side
//! effects (inject the synthetic run).
//!
//! Delivery policy (mirrors the child fan-in router, same bug class):
//!
//! - **Hold** while the agent is mid-turn. An injection must never land mid-turn — held injections are
//!   exactly the fan-in injection bug (results not injected → hang).
//!   Sub-agent runs do NOT hold reports (smoke 20261230_3556ac12: a three-
//!   minute embargo behind unrelated children) — the mid-turn gate above is
//!   the whole serialization story.
//! - **Quiet window, report what is terminal** (J-b, issue #30): the wake
//!   waits out [`BG_WAKE_QUIET`] anchored on the *newest* unreported terminal
//!   outcome — each new completion pushes the deadline out (debounce), so a
//!   completion burst costs one wake — and fires the moment that deadline
//!   passes and the hold gates above are clear, listing every not-yet-reported
//!   terminal outcome. A *bounded* sibling still running no longer holds the
//!   report: a 40-minute tail must not delay a finished sibling's verdict,
//!   and the tail is reported again when it ends. Indefinite daemons
//!   (`timeout_ms == 0`) are the limiting case — a server never "finishes",
//!   so waiting on it would swallow the reports of jobs that did (the hold
//!   bug this policy replaced). The hold postpones a wake; it never restarts
//!   the window behind one.
//! - **Cancelled is not wake-worthy**: a user-initiated Ctrl+C cancel is
//!   already surfaced by the status-bar notice; waking the agent to narrate
//!   it would burn a turn the user never asked for. Done/TimedOut/Error are
//!   outcomes the agent must know about.
//! - **Facts before delivery**: the reported flag is flipped before the
//!   synthetic run is handed to the loop, and every task is reported at most
//!   once — a later wake (tasks spawned during the report turn) lists only
//!   the new outcomes.
//! - **Freshness is the wake's own concern** (issue #29): [`BgWakeRouter::take_wake`]
//!   observes the registry snapshots before deciding, so a task that just
//!   went terminal is always part of the *first* wake after its finish —
//!   batching is decided on fresh state, never on a tick-lagged cache.
//! - **The wake is self-sufficient** (issue #35): each listing carries the
//!   task's output tail (≤2KB, UTF-8-safe). The registry entry may already be
//!   gone (consume-based GC after a `TaskOutput` fetch, or the 30-min
//!   fallback) — the tracked state keeps the tail and the report debt until
//!   the wake delivers, so the agent can still report from the tail.
//!
//! Consumers: feed [`BgWakeRouter::take_wake`] the registry's
//! `snapshot_all()` on an idle tick (the registry `watch` channel is the
//! change signal), pass the delivery gates, and execute the returned
//! [`BgWake`] (a transcript notice + one synthetic run). Call
//! [`BgWakeRouter::observe`] between wakes to keep [`BgWakeRouter::owes_report`]
//! fresh for display layers that must not drop a row still owing a report.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use phi_kernel_tools::background_shell::{BackgroundTaskSnapshot, BackgroundTaskStatus, tail_utf8};

/// Aggregation quiet window (issue #30): after the newest terminal outcome,
/// wait this long for its siblings before composing the wake. Notification
/// turns are full-context turns (~185K input tokens at the session's end), so
/// one wake per completion is a tax — session 20260927_4180845c paid 10 wakes
/// in 9 minutes for 100–500-char status reports. 15s collapses a completion
/// burst into one listing while an isolated completion still wakes within the
/// window of its terminal state.
pub const BG_WAKE_QUIET: Duration = Duration::from_secs(15);

/// Per-task output tail budget inside one wake (issue #35 AC3). Also the
/// capture cap when the tracked state snapshots a task's tail at terminal time.
pub const MAX_TAIL_PER_TASK: usize = 2 * 1024;

/// Total tail budget across one wake; when the batch is wide, the per-task
/// share shrinks so the synthetic turn stays bounded.
pub const MAX_TAIL_PER_WAKE: usize = 8 * 1024;

/// Cap for a raw error string embedded in the wake listing (AC: the wake is
/// bounded — an error message must not balloon the synthetic turn).
const MAX_ERROR_DESC: usize = 200;

/// In-flight work the wake must not race. The wake holds while either gate is
/// set — never injected mid-turn, never racing the child fan-in batch. A
/// bounded background job still running is deliberately *not* a gate (J-b):
/// the quiet window reports what is terminal and the long tail reports on
/// its own end.
#[derive(Debug, Clone, Copy, Default)]
pub struct BgWakeGates {
    /// A root turn is queued or running — including synthetic turns (the
    /// status machine counts: a wake composed mid-run must hold too).
    pub turn_in_flight: bool,
}

impl BgWakeGates {
    /// Nothing in flight: a headless consumer between turns.
    pub fn idle() -> Self {
        Self::default()
    }
}

/// One due wake: the transcript notice and the synthetic run input.
#[derive(Debug, Clone)]
pub struct BgWake {
    /// Plumbing line for the transcript / log.
    pub notice: String,
    /// Synthetic user input carrying the report listing.
    pub input: String,
}

/// Tracked delivery state of one background task — the facts the policy
/// decides on, kept past registry GC while a report is still owed (issue #35).
#[derive(Debug, Clone)]
pub struct BgTaskState {
    /// Registry task id (`bg_{short_uuid}`).
    pub id: String,
    /// The command line as spawned (shown capped in listings).
    pub command: String,
    /// Per-call timeout fuse in ms — `0` means the task was launched
    /// daemon-style (a server runs until it dies; nothing to wait on).
    pub timeout_ms: u64,
    /// Last observed status — terminal states are the wake-worthy candidates.
    pub status: BackgroundTaskStatus,
    /// Terminal time — the quiet window anchors on the newest of these.
    /// `None` on a terminal state means undated (test constructs only;
    /// production stamps every terminal transition) and counts as already
    /// past the window: the window may delay a wake, never lose one.
    pub finished_at: Option<Instant>,
    /// Last ≤2KB of combined output, captured at the terminal transition.
    /// The wake is self-sufficient with it: even if the registry entry is
    /// GC'd (consume-based, or the 30-min fallback), the agent can still
    /// report from this tail (issue #35).
    pub output_tail: String,
    /// Process exit code (set on `Done` / terminal observations).
    pub exit_code: Option<i32>,
    /// Full-output spill artifact path written at background completion when
    /// the output exceeded the wake tail budget. Named in the wake so the
    /// agent can `Read` the complete output without a ToolOutput round-trip.
    pub output_spill: Option<String>,
    /// Whether the registry entry was already marked consumed (GC trigger;
    /// bookkeeping only — no query tool exists on the agent's face anymore).
    /// Consumed tasks say so in the listing — the tail *is* the report source.
    pub consumed: bool,
    /// Reported-at-most-once bookkeeping (issue #29): flipped *before* the
    /// synthetic run is handed over, so a crash between the two steps loses
    /// a report, never duplicates one. Private: the invariant is the
    /// router's, not each consumer's to uphold.
    reported: bool,
    /// Kill attribution (registry verdict): this death was the agent's own
    /// kill command. Such outcomes owe **no report turn** — the kill's
    /// tool result already named them — only a one-line transcript note.
    pub stopped_by_agent: bool,
    /// The kill command the attribution names (the note quotes it).
    pub stopped_by: Option<String>,
    /// Note-at-most-once bookkeeping, the `reported` sibling for attributed
    /// stops.
    note_reported: bool,
}

/// The background-task wake router: owns the tracked state and the whole
/// delivery policy (hold gates, quiet window, batch selection, report-once,
/// composition). See the module docs for the policy and its bug lineage.
#[derive(Debug, Default)]
pub struct BgWakeRouter {
    tasks: BTreeMap<String, BgTaskState>,
}

impl BgWakeRouter {
    /// A router with no tracked state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest one registry observation (`BackgroundTaskRegistry::snapshot_all`).
    ///
    /// Idempotent; called internally by [`Self::take_wake`] so the decision
    /// always runs on fresh state (issue #29). Call it directly between wakes
    /// to keep [`Self::owes_report`] current for display layers. Tracks each
    /// new task, captures its output tail at the terminal transition (once),
    /// and reconciles retention: an entry absent from the observation is
    /// forgotten only when it owes no report (`reported` or not wake-worthy) —
    /// a wake-worthy unreported outcome is kept past registry GC until its
    /// wake delivers (issue #35).
    pub fn observe(&mut self, snapshots: &[BackgroundTaskSnapshot]) {
        let live: std::collections::HashSet<&str> = snapshots.iter().map(|s| s.id.as_str()).collect();

        for snap in snapshots {
            let state = self.tasks.entry(snap.id.clone()).or_insert_with(|| BgTaskState {
                id: snap.id.clone(),
                command: snap.command.clone(),
                timeout_ms: snap.timeout_ms,
                status: BackgroundTaskStatus::Running,
                finished_at: None,
                output_tail: String::new(),
                exit_code: None,
                output_spill: None,
                consumed: snap.consumed,
                reported: false,
                stopped_by_agent: snap.stopped_by_agent,
                stopped_by: snap.stopped_by.clone(),
                note_reported: false,
            });
            if state.consumed != snap.consumed {
                state.consumed = snap.consumed;
            }
            if snap.stopped_by_agent && !state.stopped_by_agent {
                state.stopped_by_agent = true;
                state.stopped_by = snap.stopped_by.clone();
            }
            if state.status != snap.status {
                state.status = snap.status.clone();
                state.finished_at = snap.finished_at;
                if snap.status != BackgroundTaskStatus::Running {
                    // First terminal observation: snapshot the output tail so
                    // the wake can report even after the registry entry is
                    // GC'd (consume-based) — one capture, not per tick.
                    state.output_tail = snap.output_tail(MAX_TAIL_PER_TASK);
                }
            }
            if snap.status != BackgroundTaskStatus::Running {
                // Terminal facts the wake reports directly (exit code +
                // optional full-output artifact) can arrive with or after
                // the terminal transition; keep the tracked copy current.
                state.exit_code = snap.exit_code;
                if state.output_spill.is_none() {
                    state.output_spill = snap.output_spill.clone();
                }
            }
        }

        // Forgetting is debt-aware: the registry's consume-GC can drop an
        // entry whose outcome has not been reported yet — the tracked state
        // keeps it until the wake delivers (issue #29, #35).
        self.tasks.retain(|id, t| live.contains(id.as_str()) || Self::owes(t) || Self::owes_note(t));
    }

    /// Whether this task's outcome still owes the agent a wake report
    /// (issue #29): a display layer must not reap the row yet — the debt
    /// rides this state, not the display's copy.
    pub fn owes_report(&self, id: &str) -> bool {
        self.tasks.get(id).is_some_and(Self::owes)
    }

    /// The tracked state of one task, for consumers that mirror facts.
    pub fn task(&self, id: &str) -> Option<&BgTaskState> {
        self.tasks.get(id)
    }

    /// Consume the background-task wake, if one is due.
    ///
    /// Observes `snapshots` first (freshness, issue #29), then returns
    /// `Some(wake)` when the quiet window has stood ([`BG_WAKE_QUIET`],
    /// issue #30), nothing is in flight (per [`BgWakeGates`]), and at least
    /// one wake-worthy outcome has not been reported yet. Marks the reported
    /// flags before returning so a task can never be reported twice; returns
    /// `None` otherwise (the caller just retries on the next tick — the hold
    /// postpones a wake, it never drops one).
    ///
    /// `now` is the decision clock: the quiet-window deadline is compared
    /// against it, so tests pin the window without sleeping.
    pub fn take_wake(
        &mut self,
        now: Instant,
        snapshots: &[BackgroundTaskSnapshot],
        gates: BgWakeGates,
    ) -> Option<BgWake> {
        // Freshness first — even when held, so the tracked state stops
        // lagging (issue #29).
        self.observe(snapshots);

        // Hold: an injection must never land mid-turn — including synthetic
        // turns (issue #29: `running` used to be set only on keyboard submit,
        // so wakes composed mid-run and queued behind the in-flight run,
        // arriving alone minutes later). Sub-agent runs no longer hold (smoke
        // 20261230_3556ac12: they embargoed unrelated shell reports for three
        // minutes) — injection serialization is this gate's job, not an
        // embargo on reports while children work.
        if gates.turn_in_flight {
            return None;
        }

        let ready: Vec<String> = self
            .tasks
            .values()
            .filter(|t| !t.reported && !t.stopped_by_agent && is_wake_worthy(&t.status))
            .map(|t| t.id.clone())
            .collect();
        if ready.is_empty() {
            return None;
        }

        // Quiet window (issue #30): anchor on the newest terminal outcome so
        // a sibling finishing mid-window pushes the deadline out — one wake
        // for the whole burst. Gather only while a bounded sibling still
        // runs — it is the only way more completions can join this wake (a
        // daemon never joins: it must not tax reports, session
        // 20260922_6d262d0f). With nothing left to gather the window is pure
        // tax on an isolated completion — fire now (smoke 20261230_3556ac12).
        // An outcome with no `finished_at` counts as already past the window:
        // the window may delay a wake, never lose one.
        let gatherable =
            self.tasks.values().any(|t| t.timeout_ms > 0 && matches!(t.status, BackgroundTaskStatus::Running));
        if gatherable
            && let Some(newest) = ready.iter().filter_map(|id| self.tasks[id].finished_at).max()
            && now.saturating_duration_since(newest) < BG_WAKE_QUIET
        {
            return None;
        }

        // Facts before delivery: flip the flags before the caller hands the
        // synthetic run to the agent task, so a crash between the two steps
        // loses a report, never duplicates one.
        for id in &ready {
            if let Some(t) = self.tasks.get_mut(id) {
                t.reported = true;
            }
        }

        let items: Vec<&BgTaskState> = ready.iter().map(|id| &self.tasks[id]).collect();
        Some(compose_wake(&items))
    }

    /// Debt predicate: a wake-worthy outcome that has not been reported.
    /// Attributed stops (the agent's own kill) never owe a report — only the
    /// one-line note, which `take_stop_notes` settles.
    fn owes(t: &BgTaskState) -> bool {
        !t.reported && !t.stopped_by_agent && is_wake_worthy(&t.status)
    }

    /// Note debt: an attributed stop whose transcript note is still owed.
    fn owes_note(t: &BgTaskState) -> bool {
        t.stopped_by_agent && !matches!(t.status, BackgroundTaskStatus::Running) && !t.note_reported
    }

    /// The one-line transcript notes for attributed stops not yet noted.
    ///
    /// Called on the same idle tick as [`Self::take_wake`]. The note is the
    /// *only* delivery these outcomes get: naming the victim and the kill
    /// command keeps a mis-aimed `pkill` (one that stopped a sibling the
    /// agent did not mean to touch) visible without burning a report turn.
    pub fn take_stop_notes(&mut self, snapshots: &[BackgroundTaskSnapshot]) -> Vec<String> {
        self.observe(snapshots);
        let mut notes = Vec::new();
        for t in self.tasks.values_mut() {
            if Self::owes_note(t) {
                t.note_reported = true;
                notes.push(compose_stop_note(t));
            }
        }
        notes
    }
}

/// Whether a terminal task outcome should wake the agent. `Cancelled` is
/// deliberately absent — see the module docs. `Running` is not an outcome.
fn is_wake_worthy(status: &BackgroundTaskStatus) -> bool {
    matches!(status, BackgroundTaskStatus::Done | BackgroundTaskStatus::TimedOut | BackgroundTaskStatus::Error(_))
}

/// Status suffix for the wake listing: what the agent will learn without
/// calling `TaskOutput` (so it can prioritize a failed task first).
fn status_desc(status: &BackgroundTaskStatus, exit_code: Option<i32>) -> String {
    match status {
        BackgroundTaskStatus::Done => match exit_code {
            Some(code) => format!("done (exit {code})"),
            None => "done".to_string(),
        },
        BackgroundTaskStatus::TimedOut => "timed out".to_string(),
        BackgroundTaskStatus::Cancelled => "cancelled".to_string(),
        BackgroundTaskStatus::Error(e) => {
            let trimmed = e.trim();
            if trimmed.chars().count() <= MAX_ERROR_DESC {
                format!("error: {trimmed}")
            } else {
                let head: String = trimmed.chars().take(MAX_ERROR_DESC).collect();
                format!("error: {head}…")
            }
        },
        BackgroundTaskStatus::Running => "running".to_string(),
    }
}

/// Command for the wake listing, capped so a pathological 4 KB command line
/// can't blow up the synthetic message.
fn short_command(command: &str) -> String {
    const MAX: usize = 120;
    let trimmed = command.trim();
    if trimmed.chars().count() <= MAX {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(MAX).collect();
        format!("{head}…")
    }
}

/// Notification + synthetic input for one background wake.
///
/// Each listing carries its run's output tail (UTF-8-safe, ≤2KB/command and
/// ≤8KB/wake) so the agent can report from the wake alone — the tail *is*
/// the report source. Vocabulary discipline (坑 #2): the agent reads
/// "background command" and the command string as the handle; registry ids
/// are bookkeeping and never ride this face.
fn compose_wake(items: &[&BgTaskState]) -> BgWake {
    let n = items.len();
    let notice = format!("{n} background command(s) finished; waking the agent to report");
    let per_task = MAX_TAIL_PER_TASK.min(MAX_TAIL_PER_WAKE / n.max(1));
    let listing = items
        .iter()
        .map(|t| {
            let head = format!("- `{}` ({})", short_command(&t.command), status_desc(&t.status, t.exit_code));
            let full_output =
                t.output_spill.as_ref().map(|path| format!("\n  full output: {path}")).unwrap_or_default();
            let tail = tail_utf8(&t.output_tail, per_task);
            let consumed_note = if t.consumed { " (output already fetched)" } else { "" };
            if tail.is_empty() {
                format!("{head}{full_output}\n  (no output{consumed_note})")
            } else {
                format!("{head}{full_output}\n  output tail{consumed_note}:\n----\n{tail}\n----")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let input = format!(
        "[System notice] Background commands you started have finished ({n}):\n{listing}\n\n\
         If you stopped any of these yourself (a kill/pkill you ran), do NOT report those — \
         one short line at most. For the rest, report to the user first, summarizing from \
         the output tails above. If you need complete output, Read the full-output path above \
         when present; otherwise trust the output tails above. \
         Do not re-run these commands."
    );
    BgWake { notice, input }
}

/// One-line transcript note for an agent-attributed stop. Names the victim
/// command and the kill so a mis-aimed pkill stays visible without a report
/// turn. Vocabulary discipline (坑 #2): "background command", never registry
/// ids.
fn compose_stop_note(t: &BgTaskState) -> String {
    let by = t
        .stopped_by
        .as_deref()
        .map(|c| format!("your `{}`", short_command(c)))
        .unwrap_or_else(|| "your kill command".to_string());
    format!("- `{}` stopped by {} (expected — no report)", short_command(&t.command), by)
}

/// Bounded background tasks whose completion will still wake the run — the
/// background half of "will this run continue on its own?" (the guard probe
/// for the wait-state exemption, session 20261223_dfc48186).
///
/// A bounded task (`timeout_ms > 0`) always ends in a wake-worthy outcome,
/// so a turn parked on one is a wait state: [`BG_WAKE_QUIET`] then one
/// synthetic run deliver the report. Daemons (`timeout_ms == 0`) never
/// finish — nothing to await, so forever is not a wait state. Terminal
/// outcomes are deliberately NOT counted here: their delivery debt is
/// [`BgWakeRouter::owes_report`], settled within the quiet window.
pub fn tasks_awaiting_wake(snapshots: &[BackgroundTaskSnapshot]) -> usize {
    snapshots.iter().filter(|s| s.timeout_ms > 0 && matches!(s.status, BackgroundTaskStatus::Running)).count()
}

#[cfg(test)]
#[path = "bg_wake_tests.rs"]
mod bg_wake_tests;
