# Background Task Wake

A turn can end with background shell tasks still running. When they finish,
something has to tell the agent — otherwise the user watches "done" while
results pile up unread.

`phi_agent::bg_wake` owns that delivery policy. A consumer supplies the
registry observations and executes the side effects; the framework decides
**when** to wake and **what** to report.

## The contract

```rust
use phi_agent::bg_wake::BgWakeRouter;

let router = BgWakeRouter::new();

// On an idle tick: observe the registry, then ask whether to wake.
router.observe(registry.snapshot_all());
if let Some(wake) = router.take_wake() {
    // Inject the notice and the synthetic run.
    loop.submit(wake.transcript_notice());
    loop.submit(wake.synthetic_run());
}
```

`take_wake` returns `None` when there is nothing to report. `observe` keeps
`router.owes_report()` fresh for display layers that must not drop a row
still owing a report.

## The policy

- **Hold while the agent is mid-turn, or while sub-agents are still
  running.** An injection must never land mid-turn — held injections are
  exactly the fan-in injection bug (results not injected → hang).
  Sub-agents in flight would race their fan-in batch.

- **Quiet window, then report what is terminal.** The wake waits out
  `BG_WAKE_QUIET` anchored on the *newest* unreported terminal outcome —
  each new completion pushes the deadline out (a debounce), so a completion
  burst costs one wake. A *bounded* sibling still running no longer holds
  the report: a 40-minute tail must not delay a finished sibling's verdict,
  and the tail is reported again when it ends. Indefinite daemons
  (`timeout_ms == 0`) are the limiting case — a server never "finishes", so
  waiting on it would swallow the reports of jobs that did.

- **Cancelled is not wake-worthy.** A user-initiated Ctrl+C cancel is
  already surfaced by the status-bar notice; waking the agent to narrate it
  would burn a turn the user never asked for. `Done` / `TimedOut` / `Error`
  are outcomes the agent must know about.

- **Facts before delivery.** The reported flag is flipped *before* the
  synthetic run is handed to the loop, and every task is reported at most
  once — a later wake (tasks spawned during the report turn) lists only the
  new outcomes.

- **Freshness is the router's own concern.** `take_wake` observes the
  registry snapshots before deciding, so a task that just went terminal is
  always part of the *first* wake after its finish — batching is decided on
  fresh state, never on a tick-lagged cache.

- **The wake is self-sufficient.** Each listing carries the task's output
  tail (≤2KB, UTF-8-safe). The registry entry may already be gone (a
  consume-based GC after a `task_output` fetch, or the 30-minute fallback) —
  the tracked state keeps the tail and the report debt until the wake
  delivers, so the agent can still report from the tail.

## Why a separate module

This is the bg sibling of the child fan-in router
(`agent_works::multi_agent::fan_in`, surfaced as `ChildResultRouter`).
Both exist because the *delivery policy* is where the bugs live: a result
that is produced but never injected is indistinguishable from a hang, and a
result that is injected twice is a duplicate the user pays for.

Keeping the policy in the framework means a headless consumer gets the same
guarantee a TUI does. A consumer that writes its own timer will eventually
get one of those two bugs.

## See also

- [Multi-Agent](multi-agent.md) — the child fan-in router
- [Observability](observability.md) — where the per-turn metrics land