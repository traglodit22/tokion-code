//! Core native AI coding agent engine for Tokion Code.

pub mod approval;
pub mod checkpoint;
pub mod context;
pub mod engine;
pub mod lsp;
pub mod mcp;
pub mod provider;
pub mod storage;
pub mod tools;

pub use approval::{
    classify_command_risk, should_prompt, ApprovalBroker, DEFAULT_APPROVAL_TIMEOUT,
};
pub use engine::{
    run_oneshot, spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
pub use lsp::detect_lsp_servers;
pub use mcp::McpManager;
pub use provider::{choose_protocol, fallback_models, fetch_models, LlmProtocol, ProviderConfig};
pub use storage::SessionStore;
