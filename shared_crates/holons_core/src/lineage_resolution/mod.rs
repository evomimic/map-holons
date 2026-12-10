//! Committed lineage selection, independent of ordinary relationship navigation.
pub mod registry;
mod selection;
pub use selection::{calculate_latest_settled, select_settled_version, LineageEvidence};
mod publication;
#[cfg(test)]
mod tests;
pub use publication::publication_lineages;

mod affiliation;
#[cfg(test)]
mod reference_tests;
pub use affiliation::{validate_affiliation_publication, AffiliationPublication};
