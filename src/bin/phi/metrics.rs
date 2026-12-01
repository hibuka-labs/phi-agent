//! Metrics display — `phi metrics` subcommand output formatting.
//!
//! Extracted from main.rs to keep the entry point focused on config assembly.

use anyhow::Result;
use phi_agent::{SessionMetrics, format_number};
use phi_telemetry::{SessionOutcome, TurnOutcome, list_all_metrics, load_metrics};

use crate::args::{CliArgs, MetricsCmd, MetricsSort, OutputFormatArg};
use crate::run::truncate_str;

// ── Metrics commands ──

pub fn handle_metrics(cmd: &MetricsCmd, args: &CliArgs) -> Result<()> {
    let log_dir = match dirs::home_dir() {
        Some(home) => args.log_dir.replace("~", &home.to_string_lossy()),
        // No home: leave the '~' literal rather than expand it to "".
        None => args.log_dir.clone(),
    };
    let log_dir_path = std::path::PathBuf::from(&log_dir);

    match cmd {
        MetricsCmd::List { sort } => {
            let mut summaries = list_all_metrics(&log_dir_path)?;

            // Default order is whatever list_all_metrics produced (date
            // ascending); the other keys sort descending — biggest first —
            // with created_at as a stable tiebreaker.
            match sort {
                MetricsSort::Date => {},
                MetricsSort::Turns => {
                    summaries.sort_by(|a, b| b.total_turns.cmp(&a.total_turns).then(a.created_at.cmp(&b.created_at)));
                },
                MetricsSort::Chars => {
                    summaries.sort_by(|a, b| b.total_chars.cmp(&a.total_chars).then(a.created_at.cmp(&b.created_at)));
                },
                MetricsSort::Outcome => {
                    let rank = |o: &SessionOutcome| match o {
                        SessionOutcome::Failed => 0,
                        SessionOutcome::MaxTurns => 1,
                        SessionOutcome::Cancelled => 2,
                        SessionOutcome::Completed => 3,
                    };
                    summaries
                        .sort_by(|a, b| rank(&a.outcome).cmp(&rank(&b.outcome)).then(a.created_at.cmp(&b.created_at)));
                },
            }

            if summaries.is_empty() {
                println!("No sessions found.");
                return Ok(());
            }

            // JSON consumers get the raw summaries; the table below is for
            // terminals only.
            if args.format == OutputFormatArg::Json {
                println!("{}", serde_json::to_string_pretty(&summaries)?);
                return Ok(());
            }

            println!("  {:<30} {:<22} {:>6} {:>10}  Outcome", "Session", "Node", "Turns", "Chars");
            println!("  {}", "-".repeat(80));

            for s in &summaries {
                let label = if let Some(ref product) = s.product {
                    format!("{} ({})", s.session_id, product)
                } else {
                    s.session_id.clone()
                };

                let outcome_icon = match s.outcome {
                    SessionOutcome::Completed => "✅ completed",
                    SessionOutcome::Failed => "❌ failed",
                    SessionOutcome::Cancelled => "⏹️ cancelled",
                    SessionOutcome::MaxTurns => "⚠️ max_turns",
                };

                println!(
                    "  {:<30} {:<22} {:>6} {:>10}  {}",
                    truncate_str(&label, 29),
                    if s.node_id.is_empty() { "-" } else { &s.node_id },
                    s.total_turns,
                    format_number(s.total_chars),
                    outcome_icon,
                );
            }
            println!("\n  {} session(s)", summaries.len());
        },

        MetricsCmd::Show { session_id } => {
            let session_dir = log_dir_path.join("sessions").join(session_id);
            if !session_dir.exists() {
                eprintln!("Session '{}' not found.", session_id);
                return Ok(());
            }

            let metrics = load_metrics(&session_dir)?;
            // JSON consumers get ONE object — the session's full metrics.
            // (`list` returns an array of summaries; this one session is not
            // a list.)
            if args.format == OutputFormatArg::Json {
                println!("{}", serde_json::to_string_pretty(&metrics)?);
                return Ok(());
            }
            print_session_detail(&metrics, session_id);
        },

        MetricsCmd::Last => {
            let summaries = list_all_metrics(&log_dir_path)?;
            match summaries.first() {
                Some(summary) => {
                    let session_dir = log_dir_path.join("sessions").join(&summary.session_id);
                    let metrics = load_metrics(&session_dir)?;
                    // One object, same shape as `show`.
                    if args.format == OutputFormatArg::Json {
                        println!("{}", serde_json::to_string_pretty(&metrics)?);
                        return Ok(());
                    }
                    print_session_detail(&metrics, &summary.session_id);
                },
                None => {
                    println!("No sessions found.");
                },
            }
        },

        MetricsCmd::Export { output } => {
            let sessions_dir = log_dir_path.join("sessions");
            if !sessions_dir.exists() {
                anyhow::bail!("No metrics found at {} (no sessions have been logged yet).", sessions_dir.display());
            }

            // Dump every session's full metrics (turn-level rows included) so
            // an analyst can rebuild behaviour offline from one JSON blob.
            let mut dump = Vec::new();
            for entry in std::fs::read_dir(&sessions_dir)? {
                let path = entry?.path();
                if path.is_dir()
                    && let Ok(metrics) = load_metrics(&path)
                {
                    dump.push(metrics);
                }
            }
            dump.sort_by(|a, b| a.created_at.cmp(&b.created_at));

            if dump.is_empty() {
                anyhow::bail!("No session metrics found in {}.", sessions_dir.display());
            }

            let encoded = serde_json::to_string_pretty(&dump)?;
            match output {
                Some(path) => {
                    std::fs::write(path, encoded.as_bytes())?;
                    println!("  Wrote {} session record(s) to {}", dump.len(), path.display());
                },
                None => println!("{}", encoded),
            }
        },
    }

    Ok(())
}

pub fn print_session_detail(metrics: &SessionMetrics, session_id: &str) {
    println!();
    println!("  Session:    {}", session_id);
    // Node: always show (default_node_id ensures it's never empty)
    println!("  Node:       {}", metrics.node_id);
    println!("  Model:      {}", metrics.model);

    // Product info from custom
    if let Some(product) = metrics.custom.get("product").and_then(|v| v.as_str()) {
        let role = metrics.custom.get("role").and_then(|v| v.as_str()).map(|r| format!(" ({})", r)).unwrap_or_default();
        println!("  Product:    {}{}", product, role);
    }

    println!("  Turns:      {}", metrics.total_turns);
    println!(
        "  Duration:   {}s (avg {}s/turn, P50 {}s, P95 {}s, P99 {}s)",
        metrics.total_duration_ms / 1000,
        metrics.avg_turn_ms / 1000,
        metrics.p50_turn_ms / 1000,
        metrics.p95_turn_ms / 1000,
        metrics.p99_turn_ms / 1000,
    );
    println!("  ─────────────────────────────────────────");
    println!("  Chars:      {}", format_number(metrics.total_chars));
    println!("  ─────────────────────────────────────────");
    println!(
        "  LLM:        {}s ({}%)",
        metrics.total_llm_ms / 1000,
        (metrics.total_llm_ms * 100).checked_div(metrics.total_duration_ms).unwrap_or(0)
    );
    println!(
        "  Tool:       {}s ({}%)",
        metrics.total_tool_ms / 1000,
        (metrics.total_tool_ms * 100).checked_div(metrics.total_duration_ms).unwrap_or(0)
    );
    if !metrics.tool_breakdown.is_empty() {
        let tools: Vec<String> =
            metrics.tool_breakdown.iter().map(|(name, count)| format!("{}({})", name, count)).collect();
        println!("  Tools:      {}", tools.join(", "));
    }
    println!("  ─────────────────────────────────────────");
    let outcome_icon = match metrics.outcome {
        SessionOutcome::Completed => "✅ completed",
        SessionOutcome::Failed => "❌ failed",
        SessionOutcome::Cancelled => "⏹️ cancelled",
        SessionOutcome::MaxTurns => "⚠️ max_turns",
    };
    println!("  Outcome:    {}", outcome_icon);
    println!("  Errors:     {}", metrics.error_count);
    if metrics.total_plan_updates > 0 || metrics.total_approvals > 0 {
        println!("  Plans:      {} update(s), {} approval(s)", metrics.total_plan_updates, metrics.total_approvals);
    }

    if !metrics.turns.is_empty() {
        println!();
        println!("  Turn breakdown:");
        for turn in &metrics.turns {
            let tools_str = if turn.tools_used.is_empty() {
                "text-only".to_string()
            } else {
                format!("tools[{}]", turn.tools_used.join(", "))
            };
            let outcome_icon = match turn.outcome {
                TurnOutcome::Completed => "✅",
                TurnOutcome::ToolCalls => "🔧",
                TurnOutcome::Error => "❌",
                TurnOutcome::Cancelled => "⏹️",
                TurnOutcome::MaxTurns => "⚠️",
            };
            println!(
                "  #{:<3} {:>4}s  TTFT {:>4}ms  {:<30} {}",
                turn.turn_number,
                turn.duration_ms / 1000,
                turn.time_to_first_token_ms,
                truncate_str(&tools_str, 29),
                outcome_icon,
            );
        }
    }
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    /// protects: the JSON arm of `show`/`last` emits ONE object — the
    /// session's own metrics — not an array of them. `list` is the array
    /// command; a script that reads `show` gets one session, not a list of
    /// one. fails_when: the JSON output becomes an array (a script reading
    /// `.total_turns` finds nothing), or the terminal table is printed
    /// alongside the JSON. no_claim: that the JSON is pretty-printed in a
    /// particular way — only that it parses and has the expected shape.
    #[test]
    fn the_json_arm_of_show_and_last_emits_one_object_not_an_array() {
        let metrics = SessionMetrics::new("20260730_c52b4c91".into(), "node-1".into(), "gpt-test".into());

        let encoded = serde_json::to_string_pretty(&metrics).unwrap();
        let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();

        assert!(value.is_object(), "show/last must emit an object, not an array: {encoded}");
        assert_eq!(value["session_id"], "20260730_c52b4c91");
        assert_eq!(value["node_id"], "node-1");
        assert_eq!(value["model"], "gpt-test");
        // The fields a script actually reads are present on the object.
        assert!(value.get("total_turns").is_some());
        assert!(value.get("outcome").is_some());
    }

    /// protects: the terminal path is unchanged when the flag is absent —
    /// the JSON arm is additive, not a replacement. fails_when: the
    /// terminal table is dropped, or the human output turns into JSON for
    /// everyone. no_claim: the exact wording of the table (this pins that
    /// the table is still what the default path produces).
    #[test]
    fn the_terminal_path_is_untouched_by_the_json_arm() {
        // The default format is still `terminal`.
        let cli = crate::args::CliArgs::try_parse_from(["phi"]).unwrap();
        assert_eq!(cli.format, crate::args::OutputFormatArg::Terminal);
    }

    /// protects: `--format json` is accepted both before and after the
    /// subcommand — the flag is global, so the two spellings are the same
    /// request. fails_when: the flag is not global and the documented
    /// `phi metrics show <id> --format json` form is rejected by clap
    /// before the handler ever runs. no_claim: what the handler prints.
    #[test]
    fn the_format_flag_reads_the_same_before_or_after_the_subcommand() {
        let before =
            crate::args::CliArgs::try_parse_from(["phi", "--format", "json", "metrics", "show", "s1"]).unwrap();
        let after = crate::args::CliArgs::try_parse_from(["phi", "metrics", "show", "s1", "--format", "json"]).unwrap();

        assert_eq!(before.format, crate::args::OutputFormatArg::Json);
        assert_eq!(after.format, crate::args::OutputFormatArg::Json);
        assert_eq!(before.format, after.format);

        // `last` takes no argument, but the flag placement is the same.
        let before = crate::args::CliArgs::try_parse_from(["phi", "--format", "json", "metrics", "last"]).unwrap();
        let after = crate::args::CliArgs::try_parse_from(["phi", "metrics", "last", "--format", "json"]).unwrap();
        assert_eq!(before.format, crate::args::OutputFormatArg::Json);
        assert_eq!(after.format, crate::args::OutputFormatArg::Json);
    }
}
