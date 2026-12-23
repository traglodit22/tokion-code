//! Shared protocol types and zero-knowledge E2E encryption for Tokion Code.

pub mod crypto;
pub mod types;

pub use crypto::{ChannelRole, CryptoError, DeviceKeypair, E2eChannel, PROTOCOL_VERSION};
pub use types::{
    AgentKind, AgentMode, ApprovalDecision, ApprovalPolicy, ApprovalRequest, ApprovalRisk,
    CheckpointInfo, ClientCommand, CronJobSummary, DaemonEvent, EncryptedEnvelope, McpServerConfig,
    ModelInfo, PairingUri, RelayFrame, SessionMessage, SessionStatus, SessionSummary, TodoItem,
    WorktreeInfo,
};
