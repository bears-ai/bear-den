//! Transient, per-send authorization for requests containing revocable context.

use std::{fmt, future::Future, pin::Pin, sync::Arc};

use den_core::DenError;

/// Revalidates permission immediately before each inference send, including retries.
///
/// Implementations may live in runtime/leaf crates without coupling this transport
/// to their storage types. Revalidate canonical source/head/generation state and
/// release database locks and transactions before resolving successfully. Errors
/// are deliberately replaced with a content-free authorization error by transport.
pub trait LlmSendAuthorizer: Send + Sync + fmt::Debug {
    fn authorize(&self) -> Pin<Box<dyn Future<Output = Result<(), DenError>> + Send + '_>>;
}

/// Local-only policy: never part of a provider request body.
#[derive(Clone, Default)]
pub enum LlmSendPolicy {
    #[default]
    Standard,
    Authorized(Arc<dyn LlmSendAuthorizer>),
}

impl fmt::Debug for LlmSendPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => f.write_str("Standard"),
            // Never delegate to an implementation's potentially sensitive Debug.
            Self::Authorized(_) => f.write_str("Authorized([REDACTED])"),
        }
    }
}

impl LlmSendPolicy {
    pub(crate) async fn authorize(&self) -> Result<(), DenError> {
        match self {
            Self::Standard => Ok(()),
            Self::Authorized(authorizer) => authorizer
                .authorize()
                .await
                .map_err(|_| DenError::Authorization("LLM send authorization denied".to_string())),
        }
    }
}
