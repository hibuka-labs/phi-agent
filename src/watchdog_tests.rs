//! Watchdog dispatch tests (watchdog-focus §9): the three-way delivery, the
//! wake-strict mode gate, the merge/hold rules and the panic/fail-safe
//! floor. The Focus seam is a canned `LlmProvider`; the eye seam is a real
//! `BackgroundTaskRegistry`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_base::llm_trait::response::FinishReason;
use agent_base::llm_trait::types::UsageInfo;
use agent_base::llm_trait::{Capabilities, ChatRequest, ChatResponse, ChatStream, LlmError, LlmProvider};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::*;
use agent_works::focus::{JudgeReport, JudgeVerdict, WatchdogJudge};
use phi_kernel_tools::background_shell::BackgroundTaskRegistry;
use phi_kernel_tools::watchdog::{EyeEvent, JudgeBatch, WatchThresholds, WatchdogEvent, WatchdogState};

/// Counting canned provider — one `chat()` answer, plus a call counter.
struct CountingClient {
    response: Mutex<Option<String>>,
    calls: AtomicUsize,
    panic_on_chat: bool,
}

impl CountingClient {
    fn with_text(text: impl Into<String>) -> Self {
        Self { response: Mutex::new(Some(text.into())), calls: AtomicUsize::new(0), panic_on_chat: false }
    }

    fn panicking() -> Self {
        Self { response: Mutex::new(None), calls: AtomicUsize::new(0), panic_on_chat: true }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LlmProvider for CountingClient {
    async fn stream(&self, _request: ChatRequest) -> Result<ChatStream, LlmError> {
        Ok(ChatStream::new(Box::pin(futures_util::stream::empty())))
    }

    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.panic_on_chat {
            panic!("injected judge panic");
        }
        let content = self.response.lock().unwrap().take().unwrap_or_default();
        Ok(ChatResponse {
            content,
            tool_calls: vec![],
            usage: UsageInfo::default(),
            finish_reason: FinishReason::Stop,
            raw: None,
            reasoning_content: None,
            thinking_signature: None,
        })
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn info(&self) -> agent_base::llm_trait::ProviderInfo {
        agent_base::llm_trait::ProviderInfo { name: "mock".to_string(), model: "mock-model".to_string(), version: None }
    }
}

/// A registry with one registered task; returns (registry, task_id).
fn registry_with_task(command: &str) -> (Arc<BackgroundTaskRegistry>, String) {
    let registry = BackgroundTaskRegistry::new(4);
    let id = registry.register(command, None, CancellationToken::new(), None, 0).expect("register");
    (registry, id)
}

fn service_with(
    client: Arc<CountingClient>,
    mode: WatchdogMode,
    registry: Arc<BackgroundTaskRegistry>,
) -> WatchdogService {
    let judge = WatchdogJudge::new(client, "You are the output judge.", 0.8);
    WatchdogService::new(judge, mode, registry)
}

/// Let spawned judge jobs run to completion on the test runtime.
async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

fn batch(kind: &str) -> JudgeBatch {
    JudgeBatch {
        lines: vec!["error: boom".to_string()],
        kind: kind.to_string(),
        dropped: 0,
        elapsed: Duration::from_secs(133),
        bounded: true,
        prior: String::new(),
    }
}

/// Value: protects=zero LLM cost outside judged batches (§9 card "短命令零
///   Focus" + "终态必叫不经 Focus"): only a cadence-gate-passing batch ever
///   reaches Focus — short commands and terminal deliveries cost nothing.
///   fails_when=the watchdog burns judge calls on other events.
///   seam=Focus mock (call counter).
#[tokio::test]
async fn only_batches_reach_the_judge() {
    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(r#"{"action":"silent"}"#));
    let service = service_with(client.clone(), WatchdogMode::Wake, registry.clone());

    // No events at all (the short-command shape: nothing armed).
    service.submit(vec![]);
    // Non-batch events resolve without the judge (stuck is code-level).
    service.submit(vec![
        WatchdogEvent::Armed { task_id: id.clone() },
        WatchdogEvent::Stuck { task_id: id.clone(), elapsed: Duration::from_secs(600) },
        WatchdogEvent::FloodStop { task_id: id.clone() },
    ]);
    settle().await;
    assert_eq!(client.calls(), 0, "no batch, no judge call");

    // A terminal task yields no events from the eye at all (kernel-side),
    // and the wake that reports its end lives in bg_wake — untouched here.
    registry.finish(&id, Some(0), false);
    assert!(registry.watchdog_tick(std::time::Instant::now()).is_empty(), "a terminal task's eye is closed");
    settle().await;
    assert_eq!(client.calls(), 0, "terminal delivery never touches the judge");
}

/// Value: protects=the three-way delivery (§9 card "三路分发+Wake 从严"):
///   Silent/Note/Wake each route to their own channel, and notes mode keeps
///   the agent asleep. fails_when=routes cross. seam=Focus mock.
#[tokio::test]
async fn three_way_deliveries_route_by_mode() {
    // Silent: no delivery at all, and the kind is learned (no re-asking).
    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(r#"{"action":"silent","message":"expected dev noise"}"#));
    let service = service_with(client.clone(), WatchdogMode::Wake, registry.clone());
    service.submit(vec![WatchdogEvent::BatchReady { task_id: id.clone(), batch: batch("npm err") }]);
    settle().await;
    assert!(service.take_notes().is_empty(), "silent delivers nothing");
    assert!(service.take_wake(false).is_none());
    let snap = registry.snapshot(&id).unwrap();
    assert_eq!(snap.watchdog.silent_count, 1, "the silent verdict is counted");

    // Note: one comment line, no wake, in both modes.
    for mode in [WatchdogMode::Notes, WatchdogMode::Wake] {
        let (registry, id) = registry_with_task("cargo test");
        let client = Arc::new(CountingClient::with_text(
            r#"{"action":"note","message":"tests failing on main","confidence":0.6}"#,
        ));
        let service = service_with(client, mode, registry);
        service.submit(vec![WatchdogEvent::BatchReady { task_id: id, batch: batch("failed") }]);
        settle().await;
        let notes = service.take_notes();
        assert_eq!(notes.len(), 1, "mode {mode:?}");
        assert!(notes[0].contains("tests failing on main"), "{notes:?}");
        assert!(service.take_wake(false).is_none(), "a note never wakes");
    }

    // Wake: notes mode downgrades to a comment; wake mode wakes.
    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(
        r#"{"action":"wake","message":"waiting on stdin; feed it or kill it","confidence":0.95}"#,
    ));
    let service = service_with(client, WatchdogMode::Notes, registry);
    service.submit(vec![WatchdogEvent::BatchReady { task_id: id, batch: batch("waiting") }]);
    settle().await;
    assert_eq!(service.take_notes().len(), 1, "notes mode: the wake is a note");
    assert!(service.take_wake(false).is_none(), "notes mode never wakes");

    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(
        r#"{"action":"wake","message":"waiting on stdin; feed it or kill it","confidence":0.95}"#,
    ));
    let service = service_with(client, WatchdogMode::Wake, registry);
    service.submit(vec![WatchdogEvent::BatchReady { task_id: id, batch: batch("waiting") }]);
    settle().await;
    let (notice, input) = service.take_wake(false).expect("wake mode delivers a wake");
    assert!(notice.contains("cargo test"), "{notice}");
    assert!(input.contains("Background commands you started"), "{input}");
    assert!(input.contains("waiting on stdin"), "{input}");
}

/// Value: protects=the wake economics (§8 pit #9): one synthetic run per
///   window (merged items) and never injected mid-turn. fails_when=wakes
///   multiply or land mid-turn. seam=Focus mock.
#[tokio::test]
async fn wakes_merge_and_hold_mid_turn() {
    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(r#"{"action":"wake","message":"act now","confidence":0.95}"#));
    let service = service_with(client, WatchdogMode::Wake, registry);
    service.submit(vec![
        WatchdogEvent::Stuck { task_id: id.clone(), elapsed: Duration::from_secs(600) },
        WatchdogEvent::Stuck { task_id: id, elapsed: Duration::from_secs(610) },
    ]);
    // Mid-turn: held, never injected.
    assert!(service.take_wake(true).is_none());
    // Idle: both items merge into ONE synthetic run.
    let (notice, input) = service.take_wake(false).expect("one merged wake");
    assert!(notice.contains("2 background commands"), "{notice}");
    assert_eq!(input.matches("cargo test").count(), 2, "both items listed");
    assert!(service.take_wake(false).is_none(), "delivered exactly once");
}

/// Value: protects=the fail-safe and panic floor (§9 cards "Fail-safe 降级"
///   and "生命周期绑定+panic 自降级"): a broken judge degrades to a signature
///   note and a degraded badge — the watchdog is never silent, never wakes
///   through a broken path. seam=Focus mock injected failures.
#[tokio::test]
async fn broken_judge_degrades_to_note_and_badge() {
    for client in [CountingClient::with_text("not json"), CountingClient::panicking()] {
        let (registry, id) = registry_with_task("cargo test");
        let service = service_with(Arc::new(client), WatchdogMode::Wake, registry.clone());
        service.submit(vec![WatchdogEvent::BatchReady { task_id: id.clone(), batch: batch("error") }]);
        settle().await;
        let notes = service.take_notes();
        assert_eq!(notes.len(), 1, "degraded is still one visible note");
        assert!(notes[0].contains("[auto]"), "the degrade marker: {notes:?}");
        assert!(service.take_wake(false).is_none(), "a degraded path never wakes");
        let snap = registry.snapshot(&id).unwrap();
        assert!(snap.watchdog.degraded, "the badge degrades");
        assert_eq!(snap.watchdog.err_count, 1, "the err counter moves");
    }
}

/// Value: protects=the eye feedback loop (§4.1 账二 learn-to-ignore): the
///   dispatch feeds verdicts back onto the eye so the kernel's dedup gate
///   has its data. fails_when=the feedback wire breaks and dedup starves.
///   seam=Focus mock (call counter).
#[tokio::test]
async fn silent_feedback_feeds_the_eye() {
    let (registry, id) = registry_with_task("cargo test");
    let client = Arc::new(CountingClient::with_text(r#"{"action":"silent"}"#));
    let service = service_with(client.clone(), WatchdogMode::Wake, registry.clone());
    service.submit(vec![WatchdogEvent::BatchReady { task_id: id.clone(), batch: batch("npm err") }]);
    settle().await;
    assert_eq!(client.calls(), 1);

    // The verdict landed on the eye: counted silent, kind learned (the
    // kernel's dedup gate folds the next same-kind batch without asking —
    // pinned in the kernel suite).
    let snap = registry.snapshot(&id).unwrap();
    assert_eq!(snap.watchdog.silent_count, 1);
    assert_eq!(client.calls(), 1, "one batch, one call, ever");
}

/// The panic stand-in composes the same shape as the judge's own degrade.
#[test]
fn panic_degraded_is_a_note() {
    let report = panic_degraded();
    assert!(report.degraded);
    assert!(matches!(report.verdict, JudgeVerdict::Note(_)));
}

/// Value: protects=the copy discipline (watchdog-focus §9 card "文案语言守卫"
///   and §8 pit #6 plus the wire vocabulary rule): every dispatch string is
///   ASCII-only and the model-facing wake input keeps the "background
///   command" vocabulary — no internal bookkeeping words ride it. Sampled
///   from the REAL composition paths (notes, stuck, flood, wake).
///   fails_when=禁词 / non-ASCII punctuation / a brand appears.
#[tokio::test]
async fn dispatch_copy_is_ascii_and_vocabulary_clean() {
    let mut samples: Vec<String> = Vec::new();

    // Notes-mode deliveries: a judge note, the stuck note, the flood note.
    let (registry, id) = registry_with_task("cargo test");
    let service = service_with(
        Arc::new(CountingClient::with_text(r#"{"action":"silent"}"#)),
        WatchdogMode::Notes,
        registry.clone(),
    );
    service.inner.apply_report(
        &id,
        "cargo test",
        "error",
        Duration::from_secs(133),
        JudgeReport {
            verdict: JudgeVerdict::Note("tests failing on main".to_string()),
            message: "tests failing on main".to_string(),
            degraded: false,
            raw: String::new(),
        },
    );
    service.inner.apply_stuck(&id, "cargo test", Duration::from_secs(600));
    service.inner.apply_flood(&id, "cargo test");
    samples.extend(service.take_notes());

    // Wake-mode deliveries: the judge wake and the stuck wake (merged shape
    // checked separately).
    let (registry, id) = registry_with_task("build.sh");
    let service = service_with(
        Arc::new(CountingClient::with_text(r#"{"action":"silent"}"#)),
        WatchdogMode::Wake,
        registry.clone(),
    );
    service.inner.apply_report(
        &id,
        "build.sh",
        "error",
        Duration::from_secs(133),
        JudgeReport {
            verdict: JudgeVerdict::Wake("feed it or kill it now".to_string()),
            message: "feed it or kill it now".to_string(),
            degraded: false,
            raw: String::new(),
        },
    );
    service.inner.apply_stuck(&id, "build.sh", Duration::from_secs(600));
    let (notice, input) = service.take_wake(false).expect("wake mode delivers");
    samples.push(notice.clone());
    samples.push(input.clone());
    // The model-facing input leads with the system-notice shape (the bg_wake
    // seam's contract) and names the handle as "background command".
    assert!(input.starts_with("[System notice] Background commands"), "{input}");

    for s in &samples {
        assert!(s.is_ascii(), "non-ASCII in dispatch copy: {s}");
        let lowered = s.to_ascii_lowercase();
        for banned in ["task_id", "monitor", "focus", "judge", "watchdog", "phimint"] {
            assert!(!lowered.contains(banned), "`{banned}` leaked into dispatch copy: {s}");
        }
    }
}

/// The eye events this service consumes are exactly the kernel's.
#[test]
fn event_shapes_match_the_kernel() {
    // Compile-time pin: the service's match arm covers every variant.
    let ev = WatchdogEvent::Armed { task_id: "bg_1".into() };
    match ev {
        WatchdogEvent::Armed { .. }
        | WatchdogEvent::BatchReady { .. }
        | WatchdogEvent::Stuck { .. }
        | WatchdogEvent::FloodStop { .. } => {},
    }
    // And the kernel eye's events map through the registry tick.
    let _ = EyeEvent::Armed;
    let _ = WatchdogState::new(std::time::Instant::now(), WatchThresholds::default());
}
