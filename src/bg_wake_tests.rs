//! Tests for the background-task auto-wake policy (`bg_wake.rs`).
//!
//! Migrated from phi-agent-tui's shell suite (the J-a sink): covers the
//! delivery gates (root turn in flight / children running), wake-worthiness
//! (Done/TimedOut/Error wake, Cancelled doesn't), the report-once semantics,
//! the synthetic-input composition (embedded output tail, consumed
//! annotation, bounded budgets), the #29 freshness invariants (batching
//! decided on fresh state, report debt outliving registry GC), the #30
//! aggregation quiet window (burst collapse, isolation latency, deadline
//! refresh), and the J-b long-tail policy (a bounded sibling no longer
//! holds its finished siblings' reports).

use std::time::{Duration, Instant};

use phi_kernel_tools::background_shell::{BackgroundTaskRegistry, BackgroundTaskSnapshot, BackgroundTaskStatus};
use tokio_util::sync::CancellationToken;

use super::*;

/// A registry observation with everything the policy reads. Terminal tasks
/// carry their stamp; `finished_at: None` on a terminal state is the undated
/// test path (production stamps every terminal transition).
fn snap(id: &str, command: &str, status: BackgroundTaskStatus, finished_at: Option<Instant>) -> BackgroundTaskSnapshot {
    snap_with(id, command, status, finished_at, 120_000, "", false)
}

/// [`snap`] with the knobs the composition tests need: `timeout_ms == 0`
/// builds a daemon observation; `stdout` becomes the captured output tail at
/// the terminal transition.
fn snap_with(
    id: &str,
    command: &str,
    status: BackgroundTaskStatus,
    finished_at: Option<Instant>,
    timeout_ms: u64,
    stdout: &str,
    consumed: bool,
) -> BackgroundTaskSnapshot {
    BackgroundTaskSnapshot {
        id: id.to_string(),
        command: command.to_string(),
        working_dir: None,
        timeout_ms,
        status,
        started_at: Instant::now(),
        finished_at,
        stdout: stdout.to_string(),
        stderr: String::new(),
        exit_code: None,
        consumed,
        pty: false,
        waiting_input: None,
        stopped_by_agent: false,
        stopped_by: None,
        output_spill: None,
        watchdog: Default::default(),
    }
}

/// [`snap_with`] for a task the agent's own kill stopped (registry verdict).
fn snap_stopped(id: &str, command: &str, kill: &str, at: Instant) -> BackgroundTaskSnapshot {
    let mut s = snap(id, command, BackgroundTaskStatus::Done, Some(at));
    s.stopped_by_agent = true;
    s.stopped_by = Some(kill.to_string());
    s
}

fn done(id: &str, command: &str, at: Instant) -> BackgroundTaskSnapshot {
    snap(id, command, BackgroundTaskStatus::Done, Some(at))
}

fn daemon_done(id: &str, command: &str, at: Instant) -> BackgroundTaskSnapshot {
    snap_with(id, command, BackgroundTaskStatus::Done, Some(at), 0, "", false)
}

fn running(id: &str, command: &str) -> BackgroundTaskSnapshot {
    snap(id, command, BackgroundTaskStatus::Running, None)
}

/// One millisecond before / after a deadline — the ε of the acceptance
/// wording ("quiet window + ε").
const EPS: Duration = Duration::from_millis(1);

// ── Delivery gates ────────────────────────────────────────────────────────

#[test]
fn wake_holds_while_a_turn_is_in_flight() {
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [done("bg_aaaa1111", "cargo test", t0)];
    let mut gates = BgWakeGates::idle();
    gates.turn_in_flight = true;
    assert!(router.take_wake(t0 + BG_WAKE_QUIET, &snaps, gates).is_none(), "must not inject mid-turn");
    // Same state, agent idle → fires.
    assert!(router.take_wake(t0 + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).is_some());
}

#[test]
fn reports_are_never_gated_on_children() {
    // Smoke 20261230_3556ac12: two shells finished while two sub-agents ran —
    // their report sat held three minutes behind the children. The gates no
    // longer carry a child count at all: whatever the children do, a due wake
    // goes out on its own schedule. This test pins the API-level truth (the
    // wake fires with only the mid-turn gate in play) so the hold cannot
    // quietly return as another gate field.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [done("bg_aaaa1111", "cargo test", t0)];
    assert!(
        router.take_wake(t0, &snaps, BgWakeGates::idle()).is_some(),
        "an isolated completion owes no gathering — children are not in this picture"
    );
}

#[test]
fn daemon_running_does_not_hold_the_wake() {
    // Regression (session 20260922_6d262d0f): a daemon (`timeout_ms: 0`,
    // e.g. `mvn spring-boot:run`) never reaches a terminal state, so a hold
    // on "every task terminal" swallowed the report of a finished bounded
    // job forever.
    let mut router = BgWakeRouter::new();
    let snaps = [
        // Undated terminal (past the window) — this test is about the daemon
        // gate, not the quiet window.
        snap("bg_aaaa1111", "cargo test", BackgroundTaskStatus::Done, None),
        // The running observation carries the daemon's `timeout_ms: 0` marker.
        snap_with("bg_daemon01", "mvn spring-boot:run", BackgroundTaskStatus::Running, None, 0, "", false),
    ];
    let wake =
        router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("daemon must not swallow the report");
    assert!(wake.input.contains("- `cargo test`"));
    assert!(!wake.input.contains("- `mvn spring-boot:run`"), "a still-running daemon is not an outcome");
    assert!(wake.input.contains("have finished"), "no 'all finished' claim: {}", wake.input);
    assert!(!wake.input.contains("all finished") && !wake.input.contains("all tasks"), "a daemon may still be running");
}

#[test]
fn daemon_death_wakes_on_its_own() {
    // A dead server is exactly the outcome the agent must investigate.
    let mut router = BgWakeRouter::new();
    let snaps = [snap_with(
        "bg_daemon01",
        "mvn spring-boot:run",
        BackgroundTaskStatus::Error("exited".into()),
        None,
        0,
        "",
        false,
    )];
    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("dead daemon wakes");
    assert!(wake.input.contains("- `mvn spring-boot:run`"));
}

#[test]
fn wake_needs_no_bg_tasks() {
    let mut router = BgWakeRouter::new();
    assert!(router.take_wake(Instant::now(), &[], BgWakeGates::idle()).is_none());
}

// ── Freshness (issue #29) ─────────────────────────────────────────────────

#[test]
fn just_finished_tasks_join_the_first_wake() {
    // The wake must decide on *fresh* state. The loop used to take the wake
    // before the reconcile tick, so a task that went terminal between two
    // ticks missed the first wake and arrived alone a full report-turn later.
    let registry = BackgroundTaskRegistry::new(4);
    let mut router = BgWakeRouter::new();

    let one = registry.register("echo one", None, CancellationToken::new(), None, 120_000).unwrap();
    registry.update_status(&one, BackgroundTaskStatus::Done);
    let two = registry.register("echo two", None, CancellationToken::new(), None, 120_000).unwrap();
    registry.update_status(&two, BackgroundTaskStatus::Done);

    // The registry stamped both completions at their terminal transition, so
    // the first wake is due only after the quiet window; freshness (issue #29)
    // is what puts both of them in that one wake.
    let wake = router
        .take_wake(Instant::now() + BG_WAKE_QUIET, &registry.snapshot_all(), BgWakeGates::idle())
        .expect("freshly finished tasks must join the first wake");
    assert!(wake.input.contains("- `echo one`"), "first task listed: {}", wake.input);
    assert!(wake.input.contains("- `echo two`"), "second task batched into the same wake: {}", wake.input);
}

#[test]
fn take_wake_decides_on_the_snapshots_it_was_handed() {
    // Issue #29 in API shape: the wake observes before it decides — a task
    // that just went terminal is part of the *first* wake, with no separate
    // reconcile step for a consumer to forget.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    assert!(router.take_wake(t0, &[], BgWakeGates::idle()).is_none());
    let snaps = [done("bg_aaaa1111", "one", t0), done("bg_bbbb2222", "two", t0)];
    let wake = router.take_wake(t0 + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).expect("decides on fresh state");
    assert!(wake.input.contains("- `one`"));
    assert!(wake.input.contains("- `two`"));
}

// ── Quiet window (issue #30) ──────────────────────────────────────────────

#[test]
fn burst_completions_collapse_into_one_wake() {
    // AC1: two completions within the window of each other produce exactly one
    // wake listing both — the second completion refreshes the deadline, so
    // the first never fires early and strands its sibling in a wake of its own.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [
        done("bg_aaaa1111", "cargo publish a", t0),
        done("bg_bbbb2222", "cargo publish b", t0 + Duration::from_secs(10)),
        // A bounded sibling still alive keeps the window open (it may still
        // join the batch) — with nothing alive the wake fires immediately
        // (`isolated_completion_wakes_immediately`).
        running("bg_cccc3333", "cargo publish c"),
    ];

    // At the first outcome's naive deadline the batch is still quieting down.
    assert!(router.take_wake(t0 + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).is_none());

    // Window stood → exactly one wake covering the burst …
    let wake =
        router.take_wake(t0 + Duration::from_secs(25), &snaps, BgWakeGates::idle()).expect("one wake for the burst");
    assert!(wake.input.contains("- `cargo publish a`"));
    assert!(wake.input.contains("- `cargo publish b`"));

    // … and the reported-at-most-once invariant still holds afterwards.
    assert!(router.take_wake(t0 + Duration::from_secs(40), &snaps, BgWakeGates::idle()).is_none());
}

#[test]
fn isolated_completion_wakes_immediately() {
    // Smoke 20261230_3556ac12: with no bounded sibling alive, nothing can
    // join a later batch — the window would only tax the report. The batch
    // case is `burst_completions_*` / `*_long_tail_*` (a live bounded sibling
    // keeps the window open).
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [done("bg_aaaa1111", "cargo test", t0)];

    let wake = router
        .take_wake(t0, &snaps, BgWakeGates::idle())
        .expect("an isolated completion fires now — no gathering to wait for");
    assert!(wake.input.contains("- `cargo test`"));
}

#[test]
fn new_terminal_event_refreshes_the_deadline() {
    // A completion inside the window pushes the deadline out to its own finish
    // + window — one wake covers both instead of a wake each.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let first = [done("bg_aaaa1111", "job one", t0), running("bg_cccc3333", "job three")];
    assert!(
        router.take_wake(t0 + Duration::from_secs(14), &first, BgWakeGates::idle()).is_none(),
        "first outcome still quieting (a bounded sibling is alive to gather)"
    );

    // Sibling finishes at t0+14s → the deadline moves to t0+29s.
    let both = [
        done("bg_aaaa1111", "job one", t0),
        done("bg_bbbb2222", "job two", t0 + Duration::from_secs(14)),
        running("bg_cccc3333", "job three"),
    ];
    assert!(
        router.take_wake(t0 + Duration::from_secs(28), &both, BgWakeGates::idle()).is_none(),
        "deadline refreshed by the new terminal event"
    );
    let wake = router.take_wake(t0 + Duration::from_secs(29), &both, BgWakeGates::idle()).expect("one wake for both");
    assert!(wake.input.contains("- `job one`"));
    assert!(wake.input.contains("- `job two`"));
}

#[test]
fn hold_is_a_gate_not_a_fresh_window() {
    // The hold is a precondition, not a substitute (issue #30): it postpones
    // a wake but must not restart the quiet window behind it — a completion
    // held through a turn wakes as soon as the turn ends, not a window later.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [done("bg_aaaa1111", "cargo test", t0)];
    let mut gates = BgWakeGates::idle();
    gates.turn_in_flight = true;
    // The turn runs past the deadline …
    assert!(router.take_wake(t0 + Duration::from_secs(60), &snaps, gates).is_none(), "mid-turn injection is forbidden");
    // … and ends: the wake is already due, no re-quieten.
    assert!(router.take_wake(t0 + Duration::from_secs(61), &snaps, BgWakeGates::idle()).is_some());
}

#[test]
fn undated_outcomes_skip_the_quiet_window() {
    // `finished_at: None` exists only on test mocks (production stamps every
    // terminal transition) and is treated as already past the window: the
    // window may delay a wake, never lose or hold one indefinitely. The dated
    // path is covered by the tests above.
    let mut router = BgWakeRouter::new();
    let snaps = [snap("bg_aaaa1111", "cargo test", BackgroundTaskStatus::Done, None)];
    assert!(router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).is_some());
}

// ── Wake-worthiness ───────────────────────────────────────────────────────

#[test]
fn cancelled_tasks_never_wake() {
    let mut router = BgWakeRouter::new();
    let snaps = [snap("bg_aaaa1111", "sleep 30", BackgroundTaskStatus::Cancelled, None)];
    assert!(router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).is_none(), "user cancelled it deliberately");
}

#[test]
fn cancelled_is_filtered_from_a_mixed_wake() {
    let mut router = BgWakeRouter::new();
    let snaps = [
        snap("bg_cccc3333", "sleep 30", BackgroundTaskStatus::Cancelled, None),
        snap("bg_dddd4444", "cargo build", BackgroundTaskStatus::Done, None),
    ];
    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("the done task still wakes");
    assert!(wake.input.contains("- `cargo build`"));
    assert!(!wake.input.contains("- `sleep 30`"), "cancelled task must not be listed");
}

#[test]
fn timed_out_and_error_are_wake_worthy() {
    let mut router = BgWakeRouter::new();
    let snaps = [
        snap("bg_eeee5555", "long job", BackgroundTaskStatus::TimedOut, None),
        snap("bg_ffff6666", "broken job", BackgroundTaskStatus::Error("spawn failed".into()), None),
    ];
    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("failures must reach the agent");
    assert!(wake.input.contains("- `long job`"));
    assert!(wake.input.contains("- `broken job`"));
    assert!(wake.input.contains("timed out"));
    assert!(wake.input.contains("spawn failed"));
}

// ── Report-once semantics ─────────────────────────────────────────────────

#[test]
fn wake_reports_each_task_exactly_once() {
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let first = [done("bg_aaaa1111", "cargo test", t0)];
    let wake = router.take_wake(t0 + BG_WAKE_QUIET, &first, BgWakeGates::idle()).expect("first wake fires");
    assert!(wake.notice.contains('1'), "notice carries the count: {}", wake.notice);
    assert!(wake.input.contains("- `cargo test`"));
    assert!(!wake.input.contains("Task(action"), "no retired tool vocabulary in the wake: {}", wake.input);
    assert!(wake.input.contains("trust the output tails"), "the tail is the report source: {}", wake.input);
    assert!(wake.input.contains("Do not re-run"), "agent is told not to re-run: {}", wake.input);
    assert!(router.take_wake(t0 + BG_WAKE_QUIET, &first, BgWakeGates::idle()).is_none(), "already reported");

    // A NEW task spawned later (during the report turn) wakes on its own.
    let both = [done("bg_aaaa1111", "cargo test", t0), done("bg_bbbb2222", "next job", t0 + Duration::from_secs(5))];
    let wake = router
        .take_wake(t0 + BG_WAKE_QUIET + Duration::from_secs(5), &both, BgWakeGates::idle())
        .expect("new task wakes");
    assert!(wake.input.contains("- `next job`"));
    assert!(!wake.input.contains("- `cargo test`"), "old task not re-listed");
}

#[test]
fn report_debt_outlives_the_registry_entry() {
    // Issue #29/#35: the registry's consume-GC may drop an entry whose
    // outcome has not been reported yet — the tracked state keeps the debt
    // and the tail until the wake delivers, and lets go once reported.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snap = snap_with(
        "bg_aaaa1111",
        "cargo test",
        BackgroundTaskStatus::Done,
        Some(t0),
        120_000,
        "all tests passed\n",
        true,
    );
    router.observe(&[snap]);
    // The registry dropped the entry (consumed) — observations are now empty.
    router.observe(&[]);
    assert!(router.owes_report("bg_aaaa1111"), "debt survives GC");

    let wake = router.take_wake(t0 + BG_WAKE_QUIET, &[], BgWakeGates::idle()).expect("the owed report still lands");
    assert!(wake.input.contains("all tests passed"));
    assert!(!router.owes_report("bg_aaaa1111"), "settled");

    // Reported and gone from the registry → the tracked state lets go.
    router.observe(&[]);
    assert!(router.task("bg_aaaa1111").is_none());
}

// ── J-b: the long tail does not hold its siblings ─────────────────────────

#[test]
fn short_sibling_reports_at_the_window_the_long_tail_reports_later() {
    // J-b acceptance (the 40-minute publish lesson): one long bounded task
    // must not delay a finished sibling's report. The quiet window reports
    // whatever is terminal; the long tail is reported again when it ends.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let long_running = [done("bg_short001", "cargo publish a", t0), running("bg_long0001", "cargo publish b")];

    assert!(
        router.take_wake(t0 + BG_WAKE_QUIET - EPS, &long_running, BgWakeGates::idle()).is_none(),
        "still inside the window"
    );
    let wake = router
        .take_wake(t0 + BG_WAKE_QUIET + EPS, &long_running, BgWakeGates::idle())
        .expect("the short sibling must not wait for the long tail");
    assert!(wake.input.contains("- `cargo publish a`"));
    assert!(!wake.input.contains("- `cargo publish b`"), "a still-running tail is not an outcome");
    assert!(
        router.take_wake(t0 + Duration::from_secs(3600), &long_running, BgWakeGates::idle()).is_none(),
        "the short sibling is reported exactly once"
    );

    // The long tail ends at t1 → its own wake immediately (nothing left to
    // gather). The J-b doctrine stands: the tail reports on its own end — a
    // second wake, never bundled with the short sibling's earlier one.
    let t1 = t0 + Duration::from_secs(40 * 60);
    let long_done = [done("bg_short001", "cargo publish a", t0), done("bg_long0001", "cargo publish b", t1)];
    let wake = router.take_wake(t1, &long_done, BgWakeGates::idle()).expect("the tail reports on its own end");
    assert!(wake.input.contains("- `cargo publish b`"));
    assert!(!wake.input.contains("- `cargo publish a`"), "the short sibling was already reported");
}

#[test]
fn burst_completions_still_batch_when_a_long_tail_runs() {
    // The J-b wake cost is paid for with batching, not with a wake per
    // completion: two quick siblings inside the window collapse into one
    // wake even though the long tail keeps running.
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [
        done("bg_short001", "cargo publish a", t0),
        done("bg_short002", "cargo publish b", t0 + Duration::from_secs(10)),
        running("bg_long0001", "cargo publish c"),
    ];
    // At the first outcome's naive deadline the burst is still quieting down.
    assert!(router.take_wake(t0 + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).is_none());
    let wake =
        router.take_wake(t0 + Duration::from_secs(25), &snaps, BgWakeGates::idle()).expect("one wake for the burst");
    assert!(wake.input.contains("- `cargo publish a`"));
    assert!(wake.input.contains("- `cargo publish b`"));
    assert!(!wake.input.contains("- `cargo publish c`"));
}

#[test]
fn daemon_death_wakes_even_while_a_bounded_sibling_runs() {
    // J-b generalizes the session 20260922_6d262d0f regression: no
    // still-running sibling — daemon or bounded — may swallow a finished
    // outcome's report. (Before J-b a bounded sibling held even a dead
    // daemon's report to the last minute.)
    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps = [daemon_done("bg_daemon01", "mvn spring-boot:run", t0), running("bg_bbbb2222", "slow job")];
    assert!(router.take_wake(t0 + BG_WAKE_QUIET - EPS, &snaps, BgWakeGates::idle()).is_none());
    let wake = router
        .take_wake(t0 + BG_WAKE_QUIET + EPS, &snaps, BgWakeGates::idle())
        .expect("a bounded sibling no longer holds the dead daemon's report");
    assert!(wake.input.contains("- `mvn spring-boot:run`"));
    assert!(!wake.input.contains("- `slow job`"));
}

// ── Headless delivery (J-a acceptance) ────────────────────────────────────

#[test]
fn headless_consumer_receives_the_completion_without_a_tui() {
    // The second-consumer path: no App, no TUI — the whole contract is the
    // registry watch seam + this router. The entry is consumed away before
    // the wake fires (issue #35) and the report still lands, tail and all.
    let registry = BackgroundTaskRegistry::new(4);
    let watch = registry.watch();
    let mut router = BgWakeRouter::new();

    let id = registry.register("cargo test", None, CancellationToken::new(), None, 120_000).unwrap();
    registry.append_output(&id, Some("all tests passed\n"), None);
    registry.update_status(&id, BackgroundTaskStatus::Done);
    assert!(watch.has_changed().unwrap(), "the watch seam signals the change");

    // A mid-turn hold defers the wake (a hold postpones, never loses) …
    let t0 = Instant::now();
    assert!(
        router.take_wake(t0, &registry.snapshot_all(), BgWakeGates { turn_in_flight: true }).is_none(),
        "held mid-turn"
    );

    // … and the completion is delivered even though the
    // registry entry was consumed away in between.
    registry.mark_consumed(&id);
    registry.gc(Duration::ZERO);
    assert!(registry.snapshot_all().is_empty(), "precondition: the entry is gone from the registry");
    let wake = router
        .take_wake(t0 + BG_WAKE_QUIET, &registry.snapshot_all(), BgWakeGates::idle())
        .expect("headless delivery must not depend on a TUI");
    assert!(wake.input.contains("- `cargo test`"), "listed: {}", wake.input);
    assert!(wake.input.contains("all tests passed"), "tail survives registry GC: {}", wake.input);
}

// ── Composition details ───────────────────────────────────────────────────

#[test]
fn long_commands_are_capped() {
    let mut router = BgWakeRouter::new();
    let long_cmd = format!("echo {}", "x".repeat(500));
    let snaps = [snap("bg_aaaa1111", &long_cmd, BackgroundTaskStatus::Done, None)];
    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).unwrap();
    // The listing must cap the command string itself — assert on the echoed
    // payload, not total input length (the instruction text is not the cap).
    assert!(!wake.input.contains(&"x".repeat(400)), "the 500-char command must not ride whole into the listing");
    assert!(wake.input.contains('…'), "truncation marker present");
}

#[test]
fn status_desc_covers_all_variants() {
    assert_eq!(status_desc(&BackgroundTaskStatus::Done, None), "done");
    assert_eq!(status_desc(&BackgroundTaskStatus::Done, Some(0)), "done (exit 0)");
    assert_eq!(status_desc(&BackgroundTaskStatus::Done, Some(2)), "done (exit 2)");
    assert_eq!(status_desc(&BackgroundTaskStatus::TimedOut, None), "timed out");
    assert_eq!(status_desc(&BackgroundTaskStatus::Cancelled, None), "cancelled");
    assert_eq!(status_desc(&BackgroundTaskStatus::Running, None), "running");
    assert_eq!(status_desc(&BackgroundTaskStatus::Error("boom".into()), None), "error: boom");
}

#[test]
fn wake_reports_exit_code_and_full_output_artifact_path() {
    let mut s = snap_with(
        "bg_fail0001",
        "cargo test",
        BackgroundTaskStatus::Done,
        Some(Instant::now()),
        120_000,
        "test failed\n",
        false,
    );
    s.exit_code = Some(1);
    s.output_spill = Some("/tmp/captures/art_7.txt".to_string());
    let mut router = BgWakeRouter::new();
    let wake = router.take_wake(Instant::now() + BG_WAKE_QUIET, &[s], BgWakeGates::idle()).expect("wake fires");
    assert!(wake.input.contains("done (exit 1)"), "nonzero exit must be visible without a fetch: {}", wake.input);
    assert!(
        wake.input.contains("full output: /tmp/captures/art_7.txt"),
        "spill artifact path must ride the wake: {}",
        wake.input
    );
    assert!(
        wake.input.contains("Read the full-output path above"),
        "wake must point at the artifact first: {}",
        wake.input
    );
}

#[test]
fn wake_carries_each_tasks_output_tail() {
    // Issue #35: the wake is self-sufficient — the registry entry may already
    // be gone (consume-GC or the 30-min fallback), so the outcome rides in
    // the wake itself. Consumed tasks say so: the tail *is* the report source.
    let mut router = BgWakeRouter::new();
    let snaps = [
        snap_with("bg_aaaa1111", "cargo test", BackgroundTaskStatus::Done, None, 120_000, "all tests passed\n", false),
        snap_with("bg_bbbb2222", "cargo build", BackgroundTaskStatus::Done, None, 120_000, "fresh tail\n", true),
    ];
    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("wake fires");
    assert!(wake.input.contains("all tests passed"), "tail is embedded: {}", wake.input);
    assert!(wake.input.contains("fresh tail"), "consumed task's tail is embedded: {}", wake.input);
    assert!(wake.input.contains("output tail"), "tail section marker: {}", wake.input);
    assert!(wake.input.contains("output already fetched"), "consumed task is annotated: {}", wake.input);
    assert_eq!(
        wake.input.matches("output already fetched").count(),
        1,
        "only the consumed task is annotated: {}",
        wake.input
    );
}

#[test]
fn wake_tail_budget_is_bounded_and_utf8_safe() {
    // AC3: the wake is bounded. Five fat multi-byte tails share an 8KB wake
    // budget (per-task share shrinks), a raw error string is capped, and no
    // truncation may split a code point (no U+FFFD in the composed turn).
    let mut router = BgWakeRouter::new();
    let fat_tail = "中".repeat(4000); // 12KB of 3-byte code points
    let snaps = [
        snap_with("bg_job0001", "job-1", BackgroundTaskStatus::Done, None, 120_000, &fat_tail, false),
        snap_with("bg_job0002", "job-2", BackgroundTaskStatus::Done, None, 120_000, &fat_tail, false),
        snap_with("bg_job0003", "job-3", BackgroundTaskStatus::Done, None, 120_000, &fat_tail, false),
        snap_with("bg_job0004", "job-4", BackgroundTaskStatus::Done, None, 120_000, &fat_tail, false),
        snap_with("bg_job0005", "job-5", BackgroundTaskStatus::Error("E".repeat(500)), None, 120_000, &fat_tail, false),
    ];

    let wake = router.take_wake(Instant::now(), &snaps, BgWakeGates::idle()).expect("wake fires");
    assert!(!wake.input.contains('\u{FFFD}'), "truncation must never split a code point");

    // Per-task tail share = min(2KB, 8KB / 5) bytes → each tail keeps only
    // whole '中' chars that fit that share.
    let per_task = MAX_TAIL_PER_TASK.min(MAX_TAIL_PER_WAKE / 5);
    let expected_chars = 5 * (per_task / 3);
    assert_eq!(wake.input.matches('中').count(), expected_chars, "tails share the wake budget");

    // The raw error string is capped at MAX_ERROR_DESC chars …
    assert_eq!(wake.input.matches('E').count(), 200, "error description is capped");
    // … and the whole synthetic turn stays within budget + fixed overhead.
    assert!(wake.input.len() < MAX_TAIL_PER_WAKE + 2 * 1024, "wake must stay bounded: {} bytes", wake.input.len());
}

// ── Kill attribution: agent-stopped tasks owe a note, never a turn ────

#[test]
fn agent_stopped_task_does_not_wake() {
    let mut router = BgWakeRouter::new();
    let snaps = [snap_stopped("bg_aaaa1111", "mvn -o spring-boot:run", "pkill -f spring-boot:run", Instant::now())];
    assert!(
        router.take_wake(Instant::now() + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).is_none(),
        "an agent-attributed stop must not spend a report turn"
    );
}

#[test]
fn agent_stopped_task_owes_a_named_note_exactly_once() {
    let mut router = BgWakeRouter::new();
    let snaps = [snap_stopped(
        "bg_aaaa1111",
        "cd /x && mvn -o spring-boot:run -Dspring-boot.run.profiles=dev",
        "pkill -f spring-boot:run",
        Instant::now(),
    )];
    let notes = router.take_stop_notes(&snaps);
    assert_eq!(notes.len(), 1, "one note per attributed stop: {notes:?}");
    let note = &notes[0];
    assert!(
        note.contains("- `cd /x && mvn -o spring-boot:run -Dspring-boot.run.profiles=dev`"),
        "names the victim: {note}"
    );
    assert!(note.contains("pkill -f spring-boot:run"), "names the kill: {note}");
    assert!(note.contains("expected"), "marks it expected: {note}");

    let again = router.take_stop_notes(&snaps);
    assert!(again.is_empty(), "report-once semantics: {again:?}");
}

#[test]
fn mixed_batch_wakes_only_the_unattributed() {
    // One agent-killed server beside one genuinely finished test run: the
    // wake must list the test run only — the killed server is noise there.
    let mut router = BgWakeRouter::new();
    let snaps = [
        snap_stopped("bg_killed11", "mvn -o spring-boot:run", "pkill -f spring-boot:run", Instant::now()),
        done("bg_tests111", "mvn -o test", Instant::now()),
    ];
    let wake = router
        .take_wake(Instant::now() + BG_WAKE_QUIET, &snaps, BgWakeGates::idle())
        .expect("the finished test run must still wake");
    assert!(wake.input.contains("- `mvn -o test`"), "real result listed: {}", wake.input);
    assert!(
        !wake.input.contains("- `mvn -o spring-boot:run`"),
        "agent-stopped task must not be listed: {}",
        wake.input
    );
}

#[test]
fn stop_note_survives_registry_gc() {
    // The note debt must outlive the registry entry (same contract as the
    // report debt, issue #35).
    let mut router = BgWakeRouter::new();
    let snaps = [snap_stopped("bg_aaaa1111", "mvn -o spring-boot:run", "pkill -f spring-boot:run", Instant::now())];
    router.observe(&snaps);
    // Registry drops the entry (empty observation) — the note is still owed.
    let notes = router.take_stop_notes(&[]);
    assert_eq!(notes.len(), 1, "note debt outlives registry GC: {notes:?}");
}

#[test]
fn compose_wake_lets_the_model_skip_its_own_kills() {
    // Scheme 2: the instruction is conditional, so a wake that slips past
    // attribution (graceful exit 0 after a self-kill) still caps the output.
    let mut router = BgWakeRouter::new();
    let snaps = [done("bg_aaaa1111", "mvn -o spring-boot:run", Instant::now())];
    let wake = router.take_wake(Instant::now() + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).unwrap();
    assert!(
        wake.input.contains("If you stopped any of these yourself"),
        "conditional instruction missing: {}",
        wake.input
    );
    assert!(wake.input.contains("one short line at most"), "self-stops must not be re-reported: {}", wake.input);
}

// ── tasks_awaiting_wake: the guard probe's background half ─────────────

#[test]
fn tasks_awaiting_wake_counts_bounded_running_only() {
    assert_eq!(tasks_awaiting_wake(&[]), 0, "nothing dispatched — nothing awaited");
    // A bounded task still running: its terminal outcome will wake the run.
    let running = snap("bg_a", "cargo test", BackgroundTaskStatus::Running, None);
    assert_eq!(tasks_awaiting_wake(&[running]), 1);
    // A daemon never finishes — nothing to await, forever is not a wait state.
    let daemon = snap_with("bg_b", "npm run dev", BackgroundTaskStatus::Running, None, 0, "", false);
    assert_eq!(tasks_awaiting_wake(std::slice::from_ref(&daemon)), 0);
    // Terminal outcomes are the wake router's `owes_report` debt, not this
    // count — the wake fires within the quiet window and reports them.
    let done_task = snap("bg_c", "cargo test", BackgroundTaskStatus::Done, Some(Instant::now()));
    assert_eq!(tasks_awaiting_wake(std::slice::from_ref(&done_task)), 0);
    let cancelled = snap("bg_d", "x", BackgroundTaskStatus::Cancelled, Some(Instant::now()));
    assert_eq!(tasks_awaiting_wake(&[cancelled]), 0);
    // Mixed: only the bounded runner counts.
    let mixed = [snap("bg_a", "cargo test", BackgroundTaskStatus::Running, None), daemon, done_task];
    assert_eq!(tasks_awaiting_wake(&mixed), 1);
}

// ── Copy guard (shell-single-tool §7 / 坑 #2) ──────────────────────────

/// Value: protects=the vocabulary layer on wake copy — the agent reads
///   "background command" and the command string as its handle; registry ids
///   never ride the face, retired tool names are gone, and the next
///   campaign's watchdog words are not on this face at all.
///   fails_when=wake or stop-note copy carries a banned word.
///   why_new=词汇分层纪律 (坑 #2). seam=the composed strings;
///   no_claim=whether the agent obeys the note.
#[test]
fn wake_copy_is_vocabulary_clean() {
    fn assert_clean(label: &str, text: &str) {
        let lowered = text.to_ascii_lowercase();
        for banned in ["task_id", "monitor", "focus"] {
            assert!(!lowered.contains(banned), "{label} leaks `{banned}` into agent-facing copy: {text}");
        }
        let re = regex::Regex::new(r"(?i)\btasks?\b").expect("static pattern");
        assert!(!re.is_match(text), "{label} leaks the internal `task` concept into agent-facing copy: {text}");
    }

    let t0 = Instant::now();
    let mut router = BgWakeRouter::new();
    let snaps =
        [done("bg_aaaa1111", "cargo test", t0), snap_stopped("bg_bbbb2222", "npm test", "pkill -f npm test", t0)];
    let wake = router.take_wake(t0 + BG_WAKE_QUIET, &snaps, BgWakeGates::idle()).expect("finished commands owe a wake");
    assert_clean("wake notice", &wake.notice);
    assert_clean("wake input", &wake.input);

    let mut router = BgWakeRouter::new();
    let notes = router.take_stop_notes(&snaps);
    assert_eq!(notes.len(), 1, "the attributed stop owes a note");
    assert_clean("stop note", &notes[0]);
    assert!(notes[0].contains("stopped by"), "the note names the kill: {}", notes[0]);
}
