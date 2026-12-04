use std::fmt;

pub use den_core::ids::PersonalFactId;
use den_core::DenError;
use sqlx::{Sqlite, Transaction};

use crate::personal_candidates::{PersonalCandidateId, PreferredName};

/// Opaque SQLite writer fence for a short protected-output commit, never provider inference.
/// Holds no bodies or public connection. SQLx rolls the transaction back on drop/cancellation.
#[must_use = "hold the fence through the Postgres output commit, then call finish"]
pub struct PersonalFactOutputFence {
    transaction: Transaction<'static, Sqlite>,
}

impl PersonalFactOutputFence {
    pub(super) fn new(transaction: Transaction<'static, Sqlite>) -> Self {
        Self { transaction }
    }

    /// Release the writer fence after the caller's Postgres output transaction commits.
    pub async fn finish(self) -> Result<(), DenError> {
        self.transaction.commit().await?;
        Ok(())
    }
}

impl fmt::Debug for PersonalFactOutputFence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PersonalFactOutputFence([redacted])")
    }
}

/// Owner-bound, body-free dependency classification, not a reuse grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonalFactClassification {
    CurrentOwned,
    InactiveOwned,
    NotOwned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonalFactState {
    Active,
    Retracted,
    /// Retained head whose canonical lifecycle or mandatory relations no longer permit reuse.
    Suppressed,
}

/// Body-free current-head revision metadata. The fact ID is a locator, not an access grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersonalFactVersion {
    pub fact_id: PersonalFactId,
    pub state: PersonalFactState,
}

/// The head version remains addressable after retraction, preventing stale/ABA corrections.
/// Only an eligible active head carries a value. No generic serialization or model projection.
#[derive(Clone, Debug)]
pub struct PersonalFactHead {
    pub fact_id: PersonalFactId,
    pub candidate_id: PersonalCandidateId,
    pub state: PersonalFactState,
    pub preferred_name: Option<PreferredName>,
}

/// Immutable decision receipt, not a statement that the version remains active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicationReceipt {
    pub fact_id: PersonalFactId,
    pub candidate_id: PersonalCandidateId,
    pub previous_fact_id: Option<PersonalFactId>,
}
