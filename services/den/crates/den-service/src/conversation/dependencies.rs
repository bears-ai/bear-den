//! Compatibility path for the shared, value-free dependency vocabulary.

pub use den_core::context_dependencies::{require_unrestricted_metadata, ContextDependencies};

#[cfg(test)]
use den_core::{
    ids::{BearId, PersonalFactId},
    DenError,
};
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use uuid::Uuid;

#[cfg(test)]
const METADATA_FIELD: &str = "den_context_dependencies";

#[cfg(test)]
#[path = "dependencies_tests.rs"]
mod tests;
