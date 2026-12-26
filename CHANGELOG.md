# Changelog

All notable changes to phi-agent will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.27.0] - 2026-12-26

### Changed
- **Breaking (dependency):** `agent-works` requirement bumped from 0.17.2 to
  0.18.0 (the guard's graceful-stop turn and its final-warning turn) and
  `phi-kernel-tools` from 0.17.3 to 0.18.0 (a file replace reports its old
  and new contents). The framework keeps exactly one version of every chain
  crate, so the product resolves a single `agent-works` and a single
  `phi-kernel-tools`.

## [0.26.1] - 2026-12-13

### Added
- Forward the band/steer/handoff surface (`band_cap`, `collect_near_band`, `band_start`) to shell consumers


## [0.26.0] - 2026-12-04

### Added
- **The background-task wake router lives in the framework now.** The
  delivery policy for finished shell tasks — when the agent is woken, what
  is held, what is reported, and how often — used to live in the product
  shell. It now lives in `phi_agent::bg_wake`, so a headless consumer gets
  the same guarantee a TUI does; a consumer supplies the registry
  observations and executes the side effects (injecting the synthetic run).

  The policy it encodes:
  - **Hold** while the agent is mid-turn or sub-agents are still running. An
    injection must never land mid-turn — held injections are exactly the
    fan-in bug (results not injected → hang).
  - **Quiet window, then report what is terminal.** The wake waits out a
    debounce anchored on the NEWEST unreported terminal outcome, so a
    completion burst costs one wake. A bounded sibling still running no
    longer holds the report (a 40-minute tail must not delay a finished
    sibling's verdict); indefinite daemons are the limiting case and never
    swallow the reports of jobs that did finish.
  - **Cancelled is not wake-worthy** — a user-initiated cancel is already
    surfaced by the status bar, and waking the agent to narrate it would burn
    a turn nobody asked for.
  - **Facts before delivery** — the reported flag flips before the synthetic
    run is handed to the loop, and every task is reported at most once.
  - **Freshness is the router's own concern** — it observes the registry
    snapshots before deciding, so a task that just went terminal is always
    part of the first wake after its finish.
  - **The wake is self-sufficient** — each listing carries the task's output
    tail, so a task whose registry entry is already gone can still be
    reported.

- **The tool-call event carries the declared purpose.** The event log's
  audit fields now say whether a call declared a purpose, whether it was
  usable, and whether it was cut — `purpose_missing` and `purpose_overlong`
  are honest flags rather than a silent absence. The audit keeps the first
  200 characters of the declaration.

- **`--format json` on the metrics commands.** `phi metrics show <id> --format
  json` and `phi --format json metrics show <id>` are the same request, and
  the JSON arm emits one object, not an array.

- **`llm_unified::doctor` is re-exported for the product shell.** The
  provider-doctor probes — which name the breakpoint (DNS / TLS / 401 / 404 /
  429-quota / timeout) — are reachable without a framework release.

### Changed
- **Dependency requirements bumped.** `agent-base` 0.16.1 → 0.16.2,
  `agent-works` 0.17.0 → 0.17.1, `llm-unified` 0.3.0 → 0.3.2 and
  `phi-kernel-tools` 0.17.0 → 0.17.1 — one version of each family crate in
  the graph.

## [0.25.0] - 2026-11-27

### Added
- **`MemoryConfig` carries the write-path limits.** The `memory` feature's
  re-exported `MemoryConfig` gains the `limits` field from `agent-works`
  0.17.0: a product can cap the entry hook, the entry body, the stored
  entries, the stored bytes and the index bytes, and a write that blows a
  cap is refused with a five-field contract (rule, limit, actual, fix,
  candidate) instead of failing later. The defaults are unchanged — a
  config that never names `limits` behaves exactly as before.

### Changed
- **`agent-works` requirement bumped from 0.16.1 to 0.17.0** — one version of
  each family crate in the graph.

## [0.24.1] - 2026-11-22

### Fixed
- **The home directory is resolved the same way on every platform.** The
  CLI resolved `HOME` first and `USERPROFILE` second, and fell back to the
  current directory when neither was set — on Windows, where only
  `USERPROFILE` exists, and on any system with no home at all. The skill
  directory, the REPL history file, the serve debug log and the `~` in
  `--log-dir` now resolve through `dirs::home_dir()`. When no home can be
  found the fallback is the system temp directory (absolute, and it says
  so), never the current directory.

### Changed
- **Tests run on every release platform.** CI builds and runs the test
  suite on Linux, macOS and Windows instead of Linux alone — platform-only
  breaks used to reach users because nothing upstream caught them. A new
  `platform-gate` job rejects hand-rolled `HOME` / `USERPROFILE`
  environment lookups at any call site, so the Windows path cannot be
  missed again.

## [0.24.0] - 2026-11-20

### Added
- **A discarded corrupt round is filed on disk.** When the engine discards a
  corrupt tool-call batch, the raw response is kept verbatim at
  `<session>/integrity/turn-NNN-rR.json` — arguments still broken, which is
  the evidence — plus the structural facts and the text the round carried.
  The turn log points at it. The renderers stay silent on purpose:
  absorbing a corrupt round is not the user's business, but the next time a
  session shows a truncated call the evidence is a file, not a log line.

### Changed
- **Breaking (dependency):** `agent-base` requirement bumped from 0.15.0 to
  0.16.0, `agent-works` from 0.15.0 to 0.16.0, `phi-kernel-tools` from
  0.15.0 to 0.16.0, `phi-tools` from 0.10.0 to 0.11.0 and `phi-telemetry`
  from 0.9.0 to 0.10.0 — the whole family moves to one version of each
  crate in a single chain.

### License
- **Dual-licensed as MIT OR Apache-2.0.**

## [0.23.0] - 2026-11-16

### Added
- **The framework re-exports the tool-activation vocabulary.** `ActivateTool`,
  `DeferredTool`, `ToolActivation` and `ToolExposure` are now part of the
  public surface, so a product that registers a deferred tool can hand the
  engine the session's activation set without reaching into `agent-base`.

### Changed
- **Breaking (dependency):** `agent-base` requirement bumped from 0.14.0
  to 0.15.0, `agent-works` from 0.14.0 to 0.15.0, `phi-kernel-tools` from
  0.14.1 to 0.15.0, `phi-tools` from 0.9.0 to 0.10.0, `phi-telemetry` from
  0.8.0 to 0.9.0 and `llm-unified` from 0.2.0 to 0.3.0 — the whole family
  moves to one version of each crate in a single chain, so the dependency
  graph never carries two copies of a crate (which is what E0063 is).

## [0.22.0] - 2026-11-14

### Changed
- **Breaking (dependency):** `agent-base` requirement bumped from 0.13.0 to
  0.14.0, `agent-works` from 0.13.0 to 0.14.0, `phi-kernel-tools` from
  0.13.0 to 0.14.0, `phi-tools` from 0.8.1 to 0.9.0, `phi-telemetry` from
  0.7.5 to 0.8.0 and `log-core` from 0.1.4 to 0.1.5 — the whole family moves
  to one version of each crate in a single chain, so the dependency graph
  never carries two copies of a crate (which is what E0063 is).



## [0.21.1] - 2026-11-14

### Added
- **A page on tool timeouts and recovery.** The docs site now carries
  `docs/en/guide/advanced/timeout-recovery.md` and its Chinese counterpart,
  explaining what happens when a tool call times out, how the recovery entry
  point is reached, and what the agent reports when the work is interrupted
  rather than completed.

### Changed
- Documentation only — no API change. The `docs/` tree ships inside the crate,
  so the new page only becomes reachable after a release.

## [0.21.0] - 2026-11-09

### Added
- **`AgentStatus` and `ResultKind` are re-exported** from this crate, so a
  consumer can name a child's outcome without depending on the tree it came
  from.

### Changed
- **Breaking (dependency):** `agent-base` 0.13.0, `agent-works` 0.13.0,
  `llm-unified` 0.2.0, `phi-kernel-tools` 0.13.0.
- The session module moved into a directory (`session/`); internal
  reorganization, no API change.

### Fixed
- **Documentation site availability** — `docs.phiagent.dev` was unreachable from
  mainland China after its GitHub Pages certificate expired on 2026-10-26 and
  the OSS custom-domain certificate behind it expired the same day. The site is
  back on GitHub Pages with a valid certificate (Let's Encrypt, expires
  2027-01-02) and measured at 100% request success from Chinese resolvers
  (previously ~70%). See `deploy/` for the certificate-watch and site-availability
  monitors.

- **The window skeleton survives a resume.** The transcript's frame was
  rebuilt from scratch on resume, so a resumed session came back with a
  different (usually empty) window than the one it was closed with.

## [0.19.1] - 2026-10-24

### Changed
- Dependency bumps to keep the family on single versions (no code changes):
  `agent-base` 0.11.0 (per-call timeout budget, awaiting-human park),
  `agent-works` 0.11.1 (a run parked on a human answer completes),
  `phi-kernel-tools` 0.11.0 (`~` expansion in file tools), `phi-tools` 0.7.0
  (lazy Chrome lifecycle), `phi-telemetry` 0.7.3.
- Document the awaiting-human park semantics (`GuardCtx.awaiting_human`) in
  the API reference (en/zh).

## [0.19.0] - 2026-10-18

### Added
- **`plugin` / `plugin-wasm` feature flags** — plugin-pack plumbing (manifest,
  integrity registry, install/remove lifecycle); wasmtime-backed loading is
  behind `plugin-wasm`.
- **Sessions persist their home workspace** (cwd + provenance) and restore it
  on resume.
- **`FileToolOptions`** on the agent builder configures the base file tools
  (e.g. opt-in path confinement).
- Add coverage for the LLM configuration resolution priority chain.

### Fixed
- `attach_mcp` no longer swallows a discovery failure into a silent 0-tool
  success: the real cause is surfaced and the change rolled back (an HTTP lazy
  handshake made `connect_one` always succeed while `tools/list` failed).

## [0.18.1] - 2026-10-11

### Added
- **`format_number`** is now a public helper at the library root — compact metrics
  formatting (`999` plain, `1.2K`, `3.4M`), deduplicated out of the CLI metrics
  module (#42).

### Changed
- Dependency bumps: `llm-unified` 0.1.4 — SSE keep-alive sentinel / `[DONE]`
  tolerance and a more patient 429 rate-limit backoff.
- Documentation: hero slogan rework, contributors table restored in the
  all-contributors format (with `.all-contributorsrc`), good-first-issues batch 3,
  `format_number` added to the API reference, dead `blob/master` links fixed.

## [0.18.0] - 2026-10-07

### Added
- Record `ToolCallDraft` in the event log; line renderers skip drafts
- Re-export `NoticeKind` for `UserEvent::Notice` consumers
- Re-export `CompactionKind` and `CompactionOutcome` (#33)

## [0.17.0] - 2026-09-27

### Added
- **Re-export child write capability types** from `agent-works`
  (`CapabilityResolution`, `ChildToolCapability`, `resolve_capability`, etc.) so
  products can configure child-agent write permissions through the phi-agent
  facade.

### Changed
- Dependency bumps: `agent-base` 0.8.0, `agent-works` 0.9.0,
  `phi-kernel-tools` 0.9.0, `phi-telemetry` 0.7.0, `phi-tools` 0.6.0.
- `ApprovalRequest` literal sites updated for the new `source` field
  (`agent-types` 0.2.0).

## [0.16.0] - 2026-09-18

### Added
- **`memory` feature**: forwards `agent-works/memory` for persistent
  auto-memory (Claude Code compatible storage).
- **Re-export `RepeatToolLimitConfig` / `RepeatToolLimitMiddleware`** from
  agent-base so products can configure repeated-tool-call-loop breaking
  via the phi-agent facade.
- **Skill injection plumbing** + JSONL session resume support.

## [0.15.0] - 2026-09-11

### Added
- **Facade completion** — new re-exports so products can depend on `phi-agent`
  alone (no direct agent-base / agent-works / phi-kernel-tools /
  llm-unified dependencies):
  - `llm_trait` (module: `LlmProvider`, `Protocol`, `config::LlmConfig`) and
    `create_provider` — LLM provider construction via the facade.
  - `MaxTurnsNudgeConfig` / `MaxTurnsNudgeMiddleware` (agent-base engine).
  - `UserEvent` (agent-base plan/user lifecycle events).
  - `DefaultGuard` / `DefaultGuardConfig` / `ReasoningOnlyAction`
    (agent-works guard).
  - `AgentSnapshot` / `RegistrySnapshot` (multi-agent registry; behind
    `multi-agent`).
  - `ChildResultRoute` / `ChildResultRouter` — child-result fan-in delivery
    policy with data-only routes (hold-until-idle, per-report clamping cap
    `MAX_REPORT_CHARS`); UI copy stays with the product (behind `multi-agent`).
  - `LocalShellTool` (behind `shell`).
  - `Skill` / `PromptSkill` (behind `skill`).
  - `ToolDecision`, `CheckpointData`, `CheckpointStep` (agent-base types).
  - `Language`, `ToolRegistry`, `RetryOnError`, `AllowAllApprovalHandler`,
    `DenyAllApprovalHandler`, `ChatMessage` (agent-base types).
  - `ContextCompaction`, `ContextWindowManager`, `estimate_messages_tokens`,
    `first_system_prompt` — context-window primitives from agent-base.
  - **Token-budget window strategy** (`rotation_policy` module from
    agent-works): `TokenBudgetAction`, `TokenBudgetConfig`, `TokenBudgetCore`,
    `TokenBudgetState`, `DEFAULT_SEED_MESSAGE`, `build_context_window_info`,
    `token_budget_base_overhead`.

- `QueuedApprovalHandler` + `ApprovalItem` (`cli::approval`): enqueue each
  approval request to a channel the UI drains and answer via a per-request
  oneshot; serializes parallel sub-agent prompts. Sunk down from phimint's
  TUI layer — any phi-agent UI runtime needs the same pattern.

- `base_agent_builder_no_compression()` — builder variant that skips
  `CompressionMiddleware` setup (for consumers that manage context rotation
  themselves).

### Changed
- Dependencies: agent-base 0.6.0, agent-works 0.7.0,
  phi-kernel-tools 0.7.0, phi-tools 0.5.0, phi-telemetry 0.4.0.

## [0.14.0] - 2026-09-06

### Added
- Multi-agent runtime and tool-result details exposed in the public API;
  fan-in batches are kept intact when surfaced to the LLM.

### Changed
- Dependencies: agent-base 0.5.0, agent-works 0.6.0,
  phi-kernel-tools 0.6.0, phi-tools 0.5.0, phi-telemetry 0.4.0,
  llm-trait / llm-unified 0.1.2.

## [0.13.0] - 2026-08-29

### Changed
- Dependencies: agent-base 0.4.0, agent-works 0.5.0, phi-kernel-tools 0.5.0,
  phi-tools 0.4.0, phi-telemetry 0.3.0, llm-unified 0.1.1 (path override
  removed).

## [0.12.0] - 2026-08-22

### Breaking
- **Compression middleware migrated to agent-works**: `SummarizingMiddleware` and `CompressionConfig` removed from phi-agent; replaced by `CompressionMiddleware` from `agent-works` behind the `compression` feature flag.
- **`file` feature no longer includes skills**: skills are now gated behind a separate `skill` feature flag.
- **`run_turn` callback requires `'static` bound**.
- **Dependency bumps**: `agent-base` 0.3.0, `agent-works` 0.4.0, `phi-kernel-tools` 0.4.0, `phi-tools` 0.3.0, `phi-telemetry` 0.2.1.

### Added
- `base_agent_builder_with_options()` — builder variant accepting custom `CompressionConfig`.
- `clear_compression_cache()` — clear the compression summary cache from REPL `/compact` command.
- `run_compact_session()` — manually trigger session compression with three-state return.
- New feature flags: `focus`, `compression`, `skill` (all granular, not bundled in `file`).
- Compression lifecycle event rendering in terminal (Progress, Structured events).
- `FinishReason` re-export from `agent-base`.
- `base_agent_builder_with_excludes()` now delegates to `base_agent_builder_with_options()`.

### Changed
- Default features now include `focus` and `compression`.
- `full` features now include `skill`, `focus`, `compression`.
- Compression uses `ContextCompactor` from agent-works (hybrid retention + stable-prefix cache).

### Fixed
- REPL command input no longer includes leading `/`.
- Compression compact_session returns `Option<bool>` for three-state semantics.

## [0.11.1] - 2026-08-17

### Added
- `base_agent_builder_with_excludes()` — builder variant that skips specific kernel tools (e.g. when an app re-registers its own `update_plan`).
- `update_plan` tool is default-registered in `base_agent_builder()`.
- Session turn-number resume for continued conversations.
- Re-export `agent-works` multi-agent types (`ChildPermissionMode`, `MultiAgentConfig`).

### Changed
- Skills directory moves from `.phi/skills` to `.claude/skills`, aligning with the Claude Code directory layout.
- Bump dependencies to `agent-works` 0.3.0 and `phi-kernel-tools` 0.3.0 (child permission modes, `denied_tools`, file-tool path sandbox removal).

## [0.11.0] - 2026-08-14

### Changed
- **Migrate to agent-base 0.2.0 Tool API** (breaking): tools now implement `description()` + `schema()` instead of `definition()`; tool results are `Vec<Content>` instead of `ToolOutput`; `ToolControlFlow` is replaced by `Content`.
- **Sub-agent events render via `agent_id`** (breaking): `SubAgentEvent` is removed — sub-agent streaming events reuse the parent event type, keyed by `agent_id`.
- Bump dependencies to their 0.2.0 releases: `agent-base`, `agent-works`, `phi-kernel-tools`, `phi-tools`, `phi-telemetry`.

### Added
- `denied` flag surfaced in `tool_call_finished` JSON output.
- Coverage backfill for factory/server/prompt, plus an `llvm-cov` CI gate.

### Removed
- `ToolControlFlow` / `ToolOutput` re-exports (superseded by `Content`).

## [0.10.1] - 2026-08-13

### Added
- **`edit_file` kernel tool wired into `base_agent_builder()`** — phi-kernel-tools already shipped `edit_file` (precision text replacement with uniqueness checks, overlap detection, atomic writes, and CRLF/LF preservation), but it wasn't registered. It's now available by default with the `file` feature, alongside `read_file`/`write_file`/`list_files`.

### Changed
- Sync EN/ZH file-tools docs: document `edit_file`, fix the truncation description, and add the `full` feature.
- Bump version to 0.10.1

## [0.9.1] - 2026-08-11

### Added
- **`phi serve --bridge`** — re-enables the legacy NDJSON bridge protocol for SDK consumption (Python, Node.js). The default `phi serve` still uses JSON-RPC 2.0 / MCP; use `--bridge` for backward compatibility with phi-agent-python >= 0.9.1. (317 lines in `bridge_serve.rs`)

### Changed
- Bump version to 0.9.1

## [0.9.0] - 2026-08-08

### Added
- **Phase 5: File system tools** — `read_file`, `write_file`, `list_files` (phi-kernel-tools, feature gate `file`, enabled by default). The LLM can now explore, read, and modify the file system directly.
- **Phase 5: Skills → prompt-injection mode** — Skills are no longer tools. LLM discovers skills via system prompt and reads `SKILL.md` with `read_file`. This aligns with Claude Code/Codex conventions.
- **Phase 5: Memory → prompt-injection mode** — Memory is now file-based (`.phi/memory/`). No dedicated `remember`/`recall`/`forget` tools. LLM uses `read_file`/`write_file` to manage memories, same as Claude Code Memory.
- **Phase 4 收尾: CLI `phi serve` as MCP Server** — stdio + HTTP transport for external orchestrator integration. Exposes agent as a single `run` tool via JSON-RPC 2.0.
- **Phase 6: REPL debug commands** — `/events`, `/session`, `/tools`, `/snapshot`, `/snapshots` for session introspection.
- **Phase 6: Session snapshots** — create, list, restore, and delete session snapshots.
- **Phase 6: Memory templates** — Pre-built `.md` templates in phi-tools for project/config/user memories.
- **Phase 6: `hybrid_langgraph` example** — LangGraph ↔ phi-agent integration via MCP.
- **Phase 7: Performance benchmarks** — Criterion benchmarks for phi-agent, agent-base, agent-works, and phi-kernel-tools. Full baseline data documented.
- **Phase 7: Stress tests** — Bridge protocol concurrency tests, session isolation verification, `stress_test.sh` for process-level concurrency.
- **MCP Server bridge API** — `PhiAgent::into_mcp_server()` for programmatic use.
- New examples: `mcp_server` (MCP Server), `file_ops` (file tools)
- `agent_works::build_memory_system_prompt()` — reusable memory prompt generator

### Changed
- **Feature gate restructuring:**
  - `file` — file tools (read_file/write_file/list_files) + skills prompt-injection + memory prompt-injection. **Enabled by default.**
  - `shell` — shell execution. **Enabled by default.**
  - `multi-agent` — sub-agent spawning. Opt-in.
  - `mcp` — MCP client + server. Opt-in.
  - `browser` — CDP browser automation (21 tools). Opt-in.
  - `full` — all features. One-click enable.
  - `skill` feature removed — skills now work through file tools (prompt-injection mode).
- Skills: `LazySkillPrompter` is now the default (compact listing with file paths). Removed old skill-specific tools (`ListSkillsTool`, `SkillDetailTool`, `ApplySkillTool`).
- System prompt now includes persistent memory instructions (`.phi/memory/` directory, `MEMORY.md` index, frontmatter convention).
- All phi-agent layer functions return `AgentResult` instead of `anyhow::Result` (Phase 1)
- **MCP hub uses `tokio::sync::Mutex`** instead of `std::sync::Mutex` for async safety.
- **`attach_mcp` registers only the new server's tools** (O(1) instead of O(n) re-registration).
- **Removed `io_err`/`serde_err` helpers** — `From<io::Error>` and `From<serde_json::Error>` impls added to agent-base's `AgentError`.
- Bump version to 0.9.0

### Removed
- phi-kernel-tools `skill` feature and associated 3 tools (`ListSkillsTool`, `SkillDetailTool`, `ApplySkillTool`)
- agent-works `with_skill_detail_tool_factory()` and `with_list_skills_tool_factory()` builder methods
- Old `bridge` module (replaced by MCP Server)
- `src/error.rs` — `io_err()` and `serde_err()` helper functions (replaced by From impls)

## [0.3.0] - 2026-08-06

### Added
- Browser automation tools (21 CDP tools) behind `browser` feature gate
- Bridge protocol: stdio NDJSON mode for SDK consumption (`phi serve`)
- Refactored CLI: `run.rs`, `metrics.rs`, `init.rs` submodules
- Shared example boilerplate via `examples/common/mod.rs`

### Changed
- Bump `phi-tools` to 0.1.4

### Fixed
- `ReasoningEffort` now derives `Default` (agent-base 0.1.12)

## [0.2.9] - 2026-08-06

### Added
- `phi serve` now reports the registered tool count when the bridge server is ready
- `Default` implementation for `PhiAgentConfig` — supports struct update syntax

### Changed
- Bump `agent-base` to 0.1.12

## [0.2.8] - 2026-08-06

### Added
- Good first issue suggestions and PR template for community contributions
- Contributors section in README with all-contributors placeholder

### Changed
- Refactored CLI — split `main.rs` into `run.rs` and `metrics.rs` submodules
- Rewritten CONTRIBUTING.md with single-repo quick start and 48h review SLA
- Added differentiation vs other frameworks (LangChain, CrewAI, AutoGen) to README
- Added community maintenance guidelines to CLAUDE.md

### Fixed
- Bridge `ProxyTool` now passes through real description and parameters instead of hardcoded values

## [0.2.7] - 2026-08-05

### Added
- 78 new tests covering all previously untested modules (event_log, render, bridge, compression, session, config)
- Codecov coverage integration with 80% target
- Shared test utilities (`tests/common/`) with mock LLM client and event helpers

### Changed
- Upgraded agent-base to 0.1.11

### Fixed
- CI release workflow permissions for cross-repo access
- aarch64 cross-compile in release workflow
- Unused imports in shared test utilities

## [0.2.6] - 2026-08-05

### Added
- `phi serve` — NDJSON stdio bridge for SDK consumption (Python, Node.js, etc.)
- `list_tools()` now returns rich metadata: `origin` (crate name) and `version` for each tool
- CI release workflow — cross-compile for linux/darwin × x86_64/arm64

### Changed
- Exposed `bridge` module in public API for SDK authors

## [0.2.5] - 2026-08-05

### Fixed
- Serve loop race condition: events dropped after tool call in `phi serve`

## [0.2.4] - 2026-08-04

### Added
- LLM-based context compression (`SummarizingMiddleware`) — automatically summarizes earlier conversation when context window grows too large
- `list_tools()` returns `ToolMetadata` with `origin` and `version` at runtime
- `tools` REPL command to list registered tools with metadata
- `phi init` template now includes `tools` command support
- Bridge protocol tests (BR-04 empty-slot error, BR-05 session reuse, BR-06 sequential tool calls)
- Focus API types re-exported from `agent-works`

### Changed
- Metrics list: show Chars instead of Tokens, auto-default Node ID
- Tools sorted alphabetically in `tools` command output
- Upgraded agent-base to 0.1.10
- Upgraded phi-telemetry to 0.1.4

### Fixed
- Empty `node_id` in REPL mode now defaults to `phi-{current_dir_name}`
- Premature-stop prompt rules: agent no longer stops after one tool call when more work is needed
- Configurable tool output cap via `PHI_MAX_TOOL_OUTPUT_CHARS` env var (default 4000)

### Added
- `phi init` subcommand to scaffold new phi-agent projects
- `phi metrics` subcommand (list/show/last) for session observability
- 8 user guides (EN + ZH): Quick Start, Custom Tools, CLI Usage, Configuration, Focus, Architecture, Observability, Advanced
- Full i18n documentation site at [docs.phi-agent.dev](https://docs.phi-agent.dev)
- Observability card on homepage — turn logging, metrics, tracing

### Changed
- Refreshed feature cards on homepage and README — simpler, more abstract, more compelling
- Added contact info to homepage and README
- Updated docs links to use docs.phi-agent.dev domain
- Copyright updated to "hibuka labs Contributors"

## [0.1.0] - 2025-07-23

### Added
- Initial public release
- `base_agent_builder()` factory with sensible defaults
- `PhiAgent` struct wrapping `AgentRuntime`
- Terminal / JSON stream / Null renderers
- CLI entry point (`phi`) with REPL and one-shot modes
- Session management with file locking and auto-cleanup
- LLM config resolution (CLI > env > .env > default)
- `LocalShellTool` (via phi-tools)

[0.15.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.11.1...v0.12.0
[0.11.1]: https://github.com/hibuka-labs/phi-agent/compare/v0.9.0...v0.11.1
[0.9.1]: https://github.com/hibuka-labs/phi-agent/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.3.0...v0.9.0
[0.3.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.9...v0.3.0
[0.2.9]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.8...v0.2.9
[0.2.7]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/hibuka-labs/phi-agent/compare/v0.2.0...v0.2.4
[0.2.0]: https://github.com/hibuka-labs/phi-agent/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/hibuka-labs/phi-agent/releases/tag/v0.1.0
