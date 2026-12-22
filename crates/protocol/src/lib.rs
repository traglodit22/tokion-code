//! Shared protocol types and zero-knowledge E2E encryption for Tokion Code.

pub mod crypto;
pub mod types;

pub use crypto::{ChannelRole, CryptoError, DeviceKeypair, E2eChannel, PROTOCOL_VERSION};
pub use types::{
    AgentKind, ApprovalDecision, ApprovalPolicy, ApprovalRequest, ApprovalRisk, ClientCommand,
    CronJobSummary, DaemonEvent, EncryptedEnvelope, PairingUri, RelayFrame, SessionStatus,
    SessionSummary, WorktreeInfo,
};
