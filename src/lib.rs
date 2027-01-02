//! phi-agent: Rust AI Agent runtime framework — orchestration, sessions, streaming all built-in.
//! You only define tools, prompts, and domain knowledge.
//!
//! Built on agent-base and agent-works, providing builder factory, renderer,
//! config resolution, session management, and other infrastructure.
//! **Ships with zero application tools.** Kernel tools (file I/O, shell,
//! multi-agent) are available via `phi-kernel-tools` behind feature flags —
//! all off by default. Application tools are injected by consumers.

#![warn(missing_docs)]

pub mod agent;
#[cfg(feature = "shell")]
pub mod bg_wake;
pub mod bridge;
pub mod cli;
pub mod config;
pub mod event_log;
pub mod prompt;
pub mod render;
pub mod session;
#[cfg(all(feature = "shell", feature = "focus"))]
pub mod watchdog;

// ── Common agent-base types ──
// Only re-export the types consumers use most often.
// For the full type set, import directly from agent-base.
//
// Note: AgentBuilder re-exports agent_works::AgentBuilder (not agent_base::AgentBuilder)
// because phi-agent is a full-stack framework that includes multi-agent, skills, MCP, etc.
// For the bare runtime builder, use agent_base::AgentBuilder directly.
pub use agent_base::{
    Action, ActionBackend, ActionExecutor, ActionFormat, ActionOutcome, AgentError, AgentResult, AgentRuntime,
    AllowAllApprovalHandler, ApprovalDecision, ApprovalHandler, ApprovalRequest, AskAnswer, AskOption, BatchStatus,
    ChatMessage, CheckpointData, CheckpointStep, CompactionKind, CompactionOutcome, ConsecutiveFailureRecovery,
    Content, ContextCompaction, ContextWindowManager, DeferredTool, DenyAllApprovalHandler, ExecCtx, ExecError,
    FinishReason, ImageAttachment, InteractionChannel, InteractionError, Language, LlmTurnResult, Middleware,
    Observation, ObservationEvent, ParseError, ParseOutcome, PlanItem, PlanStepStatus, PostLlmCtx, PreLlmCtx,
    ReasoningConfig, ReasoningEffort, RetryOnError, RiskLevel, RunOutcome, RunState, RuntimeEvent, SafetyConfig,
    SessionError, SessionHandle, SessionId, SessionIdGenerator, SteerMessage, Tool, ToolActivation, ToolContext,
    ToolDecision, ToolExposure, ToolMetadata, ToolPolicy, ToolRegistry, ToolSearch, TurnFactMiddleware,
    TurnToolLimitMiddleware, UpdatePlanTool, UserMessageCtx, estimate_messages_tokens, first_system_prompt,
    shared_session_ids,
};

/// Text-channel leak sanitizers (re-exported for persistence/display layers:
/// scrub the model's unparsed tool-call markup before it reaches the model's
/// context or the transcript).
pub use agent_base::{is_pure_markup, strip_call_markup};
// Token-budget window strategy — a pure strategy in agent-works (agent-base
// stays strategy-free: contract + primitives only).
pub use agent_works::AgentBuilder;
pub use agent_works::rotation_policy::{
    DEFAULT_SEED_MESSAGE, DEFAULT_SEED_MESSAGE_NO_HANDOFF, HintSlot, TokenBudgetAction, TokenBudgetConfig,
    TokenBudgetCore, TokenBudgetState, band_cap, band_start, build_context_window_info, collect_near_band,
    token_budget_base_overhead,
};

// ── phi-telemetry (metrics types and storage) ──
#[cfg(feature = "telemetry")]
pub use phi_telemetry::{
    SessionMetrics, SessionOutcome, SessionSummary, TurnMetrics, TurnOutcome, list_all_metrics, load_metrics,
    save_metrics, try_load_metrics,
};

// ── agent-works ──
#[cfg(feature = "focus")]
pub use agent_works::focus::{
    Context as FocusContext, Focus, FocusError, FocusInput, FocusOutput, JudgeContext, JudgeReport, JudgeVerdict,
    WatchdogJudge,
};
#[cfg(feature = "multi-agent")]
pub use agent_works::multi_agent::{
    CapabilityResolution, ChildPermissionMode, ChildReport, ChildResultEvent, ChildToolCapability, ControlConfig,
    MultiAgentConfig, resolve_capability,
};
// Child-result fan-in delivery policy — data-only routes; the consumer renders
// the words. Sunk down from phimint's UI so any multi-agent UI reuses it.
#[cfg(feature = "multi-agent")]
pub use agent_works::multi_agent::fan_in::{ChildResultRoute, ChildResultRouter};
// Background-task wake delivery policy — the bg sibling of the fan-in router
// above: hold gates / quiet window / report-once / listing composition, so any
// consumer (TUI or headless) gets finished-task reports without owning the
// timing. Sunk down from phi-agent-tui's shell (J-a).
#[cfg(feature = "multi-agent")]
pub use agent_works::multi_agent::registry::{AgentSnapshot, AgentStatus, RegistrySnapshot, ResultKind};
#[cfg(feature = "shell")]
pub use bg_wake::{BgWake, BgWakeGates, BgWakeRouter, tasks_awaiting_wake};
#[cfg(all(feature = "shell", feature = "focus"))]
pub use watchdog::{WatchdogMode, WatchdogService};

// ── Persistent auto-memory (Phase 9b, feature-gated) ──
/// Persistent auto-memory: `MemoryConfig` is the consumer-injected policy
/// (storage root, index filename, prompt template) handed to
/// `AgentBuilder::memory_config`; `MemoryStore`, `Scenario`, `MemoryLimits`,
/// `GcReport` and `ThresholdState` are the handles a product's maintenance
/// surface needs (e.g. a `/memory` command running `gc(true)` and rendering
/// health stats). `MemoryMetrics` / `MetricsSnapshot` are the §11
/// observability counters (`/memory` tail + session metrics); `Scope` /
/// `parse_scope` feed `Scenario::search` (the product's own recall surface).
#[cfg(feature = "memory")]
pub use agent_works::memory::{
    GcReport, MemoryConfig, MemoryLimits, MemoryMetrics, MemoryStore, MetricsSnapshot, Scenario, Scope, ThresholdState,
    parse_scope,
};

// ── Framework pass-through (facade completion) ──
// These are the remaining types a product needs to name directly, so its
// Cargo.toml can depend on `phi-agent` alone. Only actually-consumed items
// are re-exported — no catch-all facade.
/// Plan / user lifecycle event types surfaced to consumers.
pub use agent_base::UserEvent;
/// Middleware that nudges the model when it nears the turn limit.
pub use agent_base::engine::max_turns_nudge::{MaxTurnsNudgeConfig, MaxTurnsNudgeMiddleware};
/// Middleware that breaks repeated identical tool-call loops (e.g. polling).
pub use agent_base::engine::repeat_tool_limit::{RepeatToolLimitConfig, RepeatToolLimitMiddleware};
/// Image mechanics shared by tools and the wire layer: magic-byte sniffing,
/// header-only dimensions, downscale-to-fit, base64 helpers and the request
/// image budget. The TUI uses `to_base64` when riding user-attached images
/// into `run_turn_with_images`.
pub use agent_base::image_ops;
/// LLM provider trait family (`LlmProvider`, `Protocol`, `config::LlmConfig`):
/// build a provider with [`create_provider`] and hand it to the runtime.
pub use agent_base::llm_trait;
/// Notice kinds for `UserEvent::Notice` — consumers match on these to decide
/// rendering (e.g. Warning → persistent red line).
pub use agent_base::types::NoticeKind;
/// Guard policies from agent-works (tool gating, reasoning-only enforcement).
pub use agent_works::guard::{
    ContractPicker, DefaultGuard, DefaultGuardConfig, FireGate, GENERIC_CONTRACT, ReasoningOnlyAction, ThrottleConfig,
    ThrottleGuard,
};
/// LLM provider factory (resolves protocol/client from an [`llm_trait`] config).
pub use llm_unified::create_provider;
/// provider-doctor probe engine (breakpoint diagnosis for a dead endpoint).
pub use llm_unified::doctor;
/// Model knowledge for the wire: capability profiles per `model@protocol`.
/// Consumers that must not fabricate facts (the product's model picker) ask
/// `lookup_known` and render "unknown" for what the registry has never heard
/// of — the default profile is a wire fallback, never knowledge.
pub use llm_unified::model_registry::{ModelProfile, ModelRegistry};

// ── Kernel tools (feature-gated) ──
#[cfg(feature = "shell")]
pub use phi_kernel_tools::local_shell::LocalShellTool;

// ── Skills (feature-gated) ──
#[cfg(feature = "skill")]
pub use agent_works::skill::{
    ActiveSkillSet, MAX_CATALOG_SKILLS, Skill, SkillCatalogRefreshMiddleware, SkillResolver, SkillTelemetry, SkillTool,
    catalog::demote_h2_headings, prompt_skill::PromptSkill, prompt_skill::SkillScope, refresh_catalog, render_catalog,
    strip_catalog,
};

// ── MCP (feature-gated) ──
#[cfg(feature = "mcp")]
pub use agent_works::mcp::{
    McpClient, McpServeConfig, McpServer, McpServerConfig, McpServerTransport, McpToolAdapter, McpToolInfo,
    McpTransport,
};

// ── Tool socket (P1: approval ledger, ${ENV:} resolution, script tools) ──
// Identity-key contract / ToolProvider / approval ledger / `${ENV:}` resolution / script-tool adapter.
// The product layer (phimint) gets these through the facade — no direct dependency on agent-works.
// Note: the ledger's `ApprovalMode` collides in name with `cli::ApprovalMode` — go through the module path
// `approval_ledger::ApprovalMode`.
pub use agent_works::approval_ledger::{
    ApprovalLedger, ApprovalTier, ExternalGate, engine_decision_for_external, gate_decision, is_external_identity_key,
};
pub use agent_works::env_ref::{EnvRefError, resolve_env_map, resolve_env_refs, system_env};
pub use agent_works::script_tool::{
    ScriptLawError, ScriptProvider, ScriptTool, ScriptToolEntry, check_run_law, pin_from_plugin_root, substitute_params,
};
pub use agent_works::tool_provider::{
    IdentityError, ToolDescriptor, ToolIdentity, ToolProvider, normalize_tool_segment,
};
pub use agent_works::{approval_ledger, env_ref, script_tool, tool_provider};

// ── Tool socket (P2: plugin packages) ──
// Manifest / registry integrity pinning / `plugin add|remove` lifecycle / loading.
// Get types via the module path (`plugin::…`) to avoid name clashes with product-layer vocabulary. The wasm
// loader lives behind the `plugin-wasm` feature (wasmtime is heavy; not pulled in by default).
pub use agent_works::plugin;
#[cfg(feature = "plugin-wasm")]
pub use agent_works::plugin::wasm;

// ── CodeAct main road (codexec-design §11 M2: `code_cell`) ──
// One resident interpreter behind one agent tool. Assembly — policy, journal,
// capability packs — is the product layer's call (sdk-assembly §3.4); get the
// vocabulary via the module path (`code_cell::…`), only the tool type is flat.
#[cfg(feature = "code-exec")]
pub use agent_works::code_cell;
#[cfg(feature = "code-exec")]
pub use agent_works::code_cell::CodeCellTool;

// ── CodeAct action backend (M3 T10: `code_act`) ──
// The ActionBackend adapter over the same engine (shape-A history rendering):
// mount it via `AgentBuilder::action_backend`, and wire the product's
// interaction surface via `AgentBuilder::interaction`.
#[cfg(feature = "code-exec")]
pub use agent_works::code_act;
#[cfg(feature = "code-exec")]
pub use agent_works::code_act::{CodeActExecutor, ExecCtxBridge};

// ── phi-agent types ──
#[cfg(feature = "compression")]
pub use agent::CompressionMiddleware;
pub use agent::{
    FileToolOptions, PhiAgent, PhiAgentConfig, base_agent_builder, base_agent_builder_no_compression,
    base_agent_builder_no_compression_with_file_options, base_agent_builder_with_excludes,
    base_agent_builder_with_file_options, base_agent_builder_with_options, clear_compression_cache,
    run_compact_session,
};
pub use agent_works::prompt::{
    DynamicToolsFragment, EnvironmentFragment, FragmentContext, PromptFragment, compose_fragments,
};
pub use cli::{ApprovalItem, ApprovalMode, AutoApprovalHandler, QueuedApprovalHandler};
pub use config::{LlmConfig, resolve_llm_config};
pub use event_log::{event_to_jsonl, event_to_value, save_turn_log};
pub use prompt::{build_system_prompt, build_system_prompt_cn, build_system_prompt_with_fragments};
pub use render::{
    EventRenderer, JsonStreamRenderer, NullRenderer, OutputFormat, create_renderer, create_stdout_renderer,
};
pub use session::{
    CwdSource, Journal, SessionContext, SessionInfo, SnapshotInfo, cleanup_expired_sessions, clear_messages_jsonl,
    create_snapshot, delete_snapshot, journal, list_sessions, list_snapshots, load_session_messages,
    persist_window_messages, read_session_cwd, read_session_cwd_source, read_session_title, resolve_session,
    restore_snapshot, validate_session_id, validate_snapshot_name, write_session_cwd, write_session_title,
};

/// Format a number with K/M suffixes for display.
///
/// - `n < 1_000` → plain number
/// - `1_000 <= n < 1_000_000` → `{:.1}K`
/// - `n >= 1_000_000` → `{:.1}M`
pub fn format_number(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod proptests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn format_number_never_panics(n: u64) {
            let _ = format_number(n);
        }

        #[test]
        fn format_number_correct_suffix(n: u64) {
            let s = format_number(n);
            if n < 1_000 {
                proptest::prop_assert_eq!(s, n.to_string());
            } else if n < 1_000_000 {
                proptest::prop_assert!(s.ends_with('K'), "expected K suffix for {}, got '{}'", n, s);
            } else {
                proptest::prop_assert!(s.ends_with('M'), "expected M suffix for {}, got '{}'", n, s);
            }
        }

        #[test]
        fn format_number_boundary_correct(n in 0u64..1_001) {
            // At the exact boundary (1000), must switch to K
            let s = format_number(n);
            if n < 1_000 {
                proptest::prop_assert!(!s.contains('K'));
                proptest::prop_assert!(!s.contains('M'));
            } else {
                proptest::prop_assert!(s.ends_with('K'));
            }
        }
    }

    #[test]
    fn format_number_pinned_examples() {
        // Spot-check the display contract at the values users actually see.
        // The K bucket intentionally renders 999_999 as "1000.0K" (one
        // decimal, rounded) — that rounding is part of the contract.
        let cases: [(u64, &str); 8] = [
            (0, "0"),
            (42, "42"),
            (999, "999"),
            (1_000, "1.0K"),
            (1_500, "1.5K"),
            (999_999, "1000.0K"),
            (1_000_000, "1.0M"),
            (2_500_000, "2.5M"),
        ];
        for (input, expected) in cases {
            assert_eq!(format_number(input), expected, "input {input}");
        }
    }
}
