use async_trait::async_trait;
use hentaipaw_engine::{ClearanceOutcome, ClearanceProvider};

/// Production `ClearanceProvider` for the walking skeleton.
///
/// The interactive WebView2 verification window is deliberately out of scope
/// for this ticket. Until it exists, a challenge cannot be completed, so this
/// provider reports `Unavailable` and the Download Job fails honestly with a
/// Clearance message instead of pretending a session was renewed.
pub struct UnavailableClearanceProvider;

#[async_trait]
impl ClearanceProvider for UnavailableClearanceProvider {
    async fn provide_clearance(&self) -> ClearanceOutcome {
        ClearanceOutcome::Unavailable
    }
}
