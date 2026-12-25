use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Result of asking for a fresh **Clearance Session**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearanceOutcome {
    /// A refreshed session is available; the engine may retry the challenged request.
    Renewed,
    /// Verification was dismissed before it completed.
    Dismissed,
    /// Verification cannot be provided right now.
    Unavailable,
}

/// Port for coordinating human-completed verification after a challenge.
///
/// Implementations must not expose raw cookie material. In this walking skeleton
/// the engine asks once when a transport reports
/// [`crate::TransportError::ChallengeRequired`] and retries once on `Renewed`.
#[async_trait]
pub trait ClearanceProvider: Send + Sync {
    async fn provide_clearance(&self) -> ClearanceOutcome;
}
