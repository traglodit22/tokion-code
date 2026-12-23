//! Core native AI coding agent engine for Tokion Code.

pub mod approval;
pub mod checkpoint;
pub mod context;
pub mod engine;
pub mod lsp;
pub mod mcp;
pub mod memory;
pub mod provider;
pub mod storage;
pub mod tools;
pub mod worktree;

pub use approval::{
    classify_command_risk, should_prompt, ApprovalBroker, DEFAULT_APPROVAL_TIMEOUT,
};
pub use engine::{
    run_oneshot, spawn_native_agent, NativeAgentConfig, NativeAgentControl, NativeAgentHandle,
};
pub use lsp::detect_lsp_servers;
pub use mcp::McpManager;
pub use memory::{
    append_global_memory, append_project_memory, discover_slash_commands, expand_custom_command,
    format_memory_for_prompt, global_memory_path, load_global_memory, load_project_memory,
    save_global_memory, save_project_memory, CustomSlashCommand, MAX_MEMORY_BYTES,
};
pub use provider::{
    choose_protocol, fallback_models, fetch_models, validate_image_attachment, ImageAttachment,
    LlmProtocol, ProviderConfig, MAX_IMAGES_PER_PROMPT, MAX_IMAGE_BASE64_BYTES,
};
pub use storage::SessionStore;
