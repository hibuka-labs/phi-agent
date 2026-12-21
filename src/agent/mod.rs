//! Agent construction and lifecycle management.
//!
//! This module provides:
//! - [`base_agent_builder`] — a pre-configured `AgentBuilder` factory
//! - [`PhiAgent`] — a thin wrapper around `AgentRuntime` with a simplified API
//! - [`PhiAgentConfig`] — tool-agnostic agent configuration
//! - Context compression middleware (feature-gated)

pub mod builder;
/// PhiAgent struct and configuration — the primary public API.
pub mod factory;

#[cfg(feature = "compression")]
pub use agent_works::compression::CompressionMiddleware;
pub use builder::{
    FileToolOptions, base_agent_builder, base_agent_builder_no_compression,
    base_agent_builder_no_compression_with_file_options, base_agent_builder_with_excludes,
    base_agent_builder_with_file_options, base_agent_builder_with_options, clear_compression_cache,
    run_compact_session,
};
pub use factory::{PhiAgent, PhiAgentConfig};
