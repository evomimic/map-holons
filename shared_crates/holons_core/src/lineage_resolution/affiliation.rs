use crate::{EuAffiliation, SmartReference};
use core_types::HolonError;

/// Publication evidence distinguishes an editable root from an already fixed fact.
/// Providers must obtain established affiliation from authoritative historical root
/// evidence or their explicit unaffiliated-only supported scope, never a selected version.
pub enum AffiliationPublication<'a> {
    /// Editable authoring before the root is first persisted.
    FirstRoot,
    /// Existing immutable fact, including a retained partial publication.
    PublishedRoot(&'a EuAffiliation),
    /// A successor derives this fact; it cannot author its own association.
    Successor(&'a EuAffiliation),
}

/// Enforces root-only authoring and immutable presence *and absence*, including
/// retained partial publication. This boundary does not prescribe EU schema names.
/// An authored association must point to the exact EU root, not its configuration.
pub fn validate_affiliation_publication(
    publication: AffiliationPublication<'_>,
    authored: Option<&SmartReference>,
) -> Result<EuAffiliation, HolonError> {
    if let AffiliationPublication::Successor(established) = publication {
        if authored.is_some() {
            return Err(HolonError::InvalidState(
                "EU affiliation is authored only on the lineage root".into(),
            ));
        }
        return Ok(established.clone());
    }
    let proposed = match authored {
        None => EuAffiliation::Unaffiliated,
        Some(target) => {
            let lineage = target.lineage_reference()?;
            if target.holon_id() != lineage.root {
                return Err(HolonError::InvalidParameter(
                    "EU affiliation must name the exact EU root, not a configuration".into(),
                ));
            }
            EuAffiliation::Affiliated(lineage)
        }
    };
    if let AffiliationPublication::PublishedRoot(established) = publication {
        let unchanged = match (established, &proposed) {
            (EuAffiliation::Unaffiliated, EuAffiliation::Unaffiliated) => true,
            (EuAffiliation::Affiliated(a), EuAffiliation::Affiliated(b)) => a.same_lineage(b),
            _ => false,
        };
        if !unchanged {
            return Err(HolonError::InvalidState(
                "Root affiliation was fixed at first publication".into(),
            ));
        }
    }
    Ok(proposed)
}
