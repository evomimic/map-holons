use derive_new::new;
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::{fmt, sync::Arc};
use tracing::info;
use type_names::relationship_names::{CoreRelationshipTypeName, ToRelationshipName};

use crate::core_shared_objects::holon::{StagedState, ValidationState};
use crate::core_shared_objects::transactions::{
    TransactionContext, TransactionContextHandle, TxId,
};
use crate::descriptors::{
    effective_relationships::relationship_declaration_for_assembly,
    inheritance::described_by_descriptor, Descriptor, RelationshipDescriptor, TargetBinding,
};
use crate::reference_layer::readable_impl::ReadableHolonImpl;
use crate::reference_layer::writable_impl::WritableHolonImpl;
use crate::{
    core_shared_objects::holon::HolonCloneModel,
    reference_layer::{HolonReference, ReadableHolon},
};
// Provides methods for creating/transient holons
use crate::{
    core_shared_objects::{
        holon::state::AccessType, transient_holon_manager::ToHolonCloneModel, Holon,
        ReadableHolonState, WriteableHolonState,
    },
    RelationshipMap,
};
use base_types::{BaseValue, MapString};
use core_types::{
    CommitValidationViolation, HolonError, HolonId, HolonNodeModel, LocalId, PropertyMap,
    PropertyName, PropertyValue, RelationshipName, TemporaryId,
};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum DuplicatePolicy {
    Enforced { allows_duplicates: bool },
    Ungoverned,
}

/// Lifecycle effect of an already-permitted relationship mutation.
///
/// This classification does not authorize an operation. Ordinary policy errors must be
/// propagated rather than converted into `PreserveLifecycle`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum RelationshipMutationEffect {
    /// Leave the staged lifecycle unchanged, as for creates,
    /// or removal of undeclared local input.
    /// This skips lifecycle classification; it does not bypass Commit validation.
    PreserveLifecycle,
    /// Promote an update to `ForUpdateNewVersion` because version-bound state changed.
    /// Creates and updates already producing a new version retain their state.
    DefinitionalChange,
    /// Promote `ForUpdate` to `ForUpdateGraphOnly` because only mutable membership changed.
    /// Never demote an existing `ForUpdateNewVersion` to graph-only.
    NonDefinitionalChange,
}

impl RelationshipMutationEffect {
    fn from_definitional(is_definitional: bool) -> Self {
        if is_definitional {
            Self::DefinitionalChange
        } else {
            Self::NonDefinitionalChange
        }
    }

    fn apply(
        self,
        holon: &mut crate::core_shared_objects::holon::StagedHolon,
    ) -> Result<(), HolonError> {
        match self {
            Self::PreserveLifecycle => Ok(()),
            Self::DefinitionalChange => holon.note_relationship_mutation(true),
            Self::NonDefinitionalChange => holon.note_relationship_mutation(false),
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct RelationshipMutationPolicy {
    effect: RelationshipMutationEffect,
    duplicate_policy: DuplicatePolicy,
    requires_occurrence_ids: bool,
    fixed_binding: Option<TargetBinding>,
}

#[derive(new, Debug, Clone)]
pub struct StagedReference {
    context_handle: TransactionContextHandle,
    id: TemporaryId, // the position of the holon with CommitManager's staged_holons vector
}

/// Capability token allowing nursery access only from this module.
pub(crate) struct StagedRefAccessKey(());

impl StagedRefAccessKey {
    fn new() -> Self {
        Self(())
    }
}

impl StagedReference {
    /// Stamps Home Space on a new lineage. Updates retain their saved ownership,
    /// even when staged while a different Space is designated.
    pub(crate) fn ensure_current_space_ownership(&mut self) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;
        if self.staged_state()? != StagedState::ForCreate {
            return Ok(());
        }
        let source = HolonReference::Staged(self.clone());
        match source.holon_descriptor() {
            Ok(_) => {}
            Err(HolonError::MissingDescribedBy { .. }) => return Ok(()),
            Err(error) => return Err(error),
        }

        let Some(space) = self.context_handle.context().get_space_holon()? else {
            return Ok(());
        };
        let relationship_name = CoreRelationshipTypeName::OwnedBy.as_relationship_name();
        let owned_by = source.related_holons(&relationship_name)?;
        let owners = owned_by
            .read()
            .map_err(|error| HolonError::FailedToAcquireLock(format!("{error}")))?
            .get_members()
            .clone();
        if owners.len() == 1
            && owners[0].relationship_target_identity(TargetBinding::Version)?
                == space.relationship_target_identity(TargetBinding::Version)?
        {
            return Ok(());
        }

        let effect = RelationshipMutationEffect::PreserveLifecycle;
        let existing_entries = Self::related_holons_with_keys(owners)?;
        let current_entries = Self::related_holons_with_keys(vec![space])?;
        // Replace cloned ownership rather than adding a second owner. The saved
        // version remains owned by its original space; only the staged copy changes.
        if !existing_entries.is_empty() {
            self.remove_related_holons_with_classification(
                &relationship_name,
                existing_entries,
                effect,
            )?;
        }
        self.add_related_holons_with_classification(
            relationship_name,
            current_entries,
            RelationshipMutationPolicy {
                effect,
                duplicate_policy: DuplicatePolicy::Ungoverned,
                requires_occurrence_ids: false,
                fixed_binding: None,
            },
        )?;
        Ok(())
    }

    /// Before the bootstrap type exists only an untouched, first-publication
    /// candidate may be designated. Compare the entire restored creation state.
    pub(crate) fn is_empty_creation(&self) -> Result<bool, HolonError> {
        let candidate = self.get_rc_holon()?;
        let candidate =
            candidate.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
        Ok(matches!(&*candidate, Holon::Staged(staged)
            if staged == &crate::core_shared_objects::holon::StagedHolon::new_for_create()))
    }

    /// Marks the underlying StagedHolon that is referenced as 'Abandoned'
    ///
    /// Prevents a commit from taking place and restricts Holon to read-only access.
    ///
    /// # Arguments
    /// * `context` - A reference to a `TransactionContext`.
    pub fn abandon_staged_changes(
        &self,
        _context: &Arc<TransactionContext>,
    ) -> Result<(), HolonError> {
        self.bound_context().ensure_staging_allowed()?;
        // Get access to the source holon
        let rc_holon = self.get_rc_holon()?;

        // Borrow the holon mutably
        let mut holon_mut = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!("Failed to acquire write lock on holon: {}", e))
        })?;

        match &mut *holon_mut {
            Holon::Staged(staged_holon) => {
                staged_holon.abandon_staged_changes()?;
            }
            _ => {
                unreachable!()
            }
        }

        Ok(())
    }

    /// Creates a new `StagedReference` from a given TemporaryId without validation.
    ///
    /// # Arguments
    /// * `id` - A TemporaryId
    ///
    /// # Returns
    /// A new `StagedReference` wrapping the provided id.
    pub fn from_temporary_id(context_handle: TransactionContextHandle, id: &TemporaryId) -> Self {
        StagedReference { context_handle, id: id.clone() }
    }

    /// Retrieves the underlying Holon handle for commit operations.
    ///
    /// This method simply delegates to the internal `get_rc_holon()` and exists
    /// so that guest commit functions can obtain the referenced holon for
    /// persistence.  It will later be restricted to the `guest` feature.
    pub fn get_holon_to_commit(
        &self,
        _context: &Arc<TransactionContext>,
    ) -> Result<Arc<RwLock<Holon>>, HolonError> {
        self.get_rc_holon()
    }

    /// Classifies the validation, node-persistence, and `CommitsAttempted` workset.
    pub fn is_live_validation_candidate(&self) -> Result<bool, HolonError> {
        match self.staged_state()? {
            StagedState::ForCreate
            | StagedState::ForUpdate
            | StagedState::ForUpdateGraphOnly
            | StagedState::ForUpdateNewVersion => Ok(true),
            StagedState::Abandoned | StagedState::Committed(_) => Ok(false),
        }
    }

    /// Replaces validation state and findings together, preserving operational errors.
    ///
    /// The staged holon's lifecycle guard refuses replacement after abandonment or commit.
    pub fn replace_validation_outcome(
        &self,
        state: ValidationState,
        findings: Vec<CommitValidationViolation>,
    ) -> Result<(), HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let mut holon = rc_holon.write().map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire staged holon write lock for validation outcome: {error}"
            ))
        })?;

        match &mut *holon {
            Holon::Staged(staged_holon) => staged_holon.replace_validation_outcome(state, findings),
            other => Err(HolonError::InvalidType(format!(
                "StagedReference points to a non-staged holon: {other:?}"
            ))),
        }
    }

    /// Returns the validation state currently recorded on this staged holon.
    pub fn validation_state(&self) -> Result<ValidationState, HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire staged holon read lock for validation state: {error}"
            ))
        })?;

        match &*holon {
            Holon::Staged(staged_holon) => Ok(staged_holon.validation_state().clone()),
            other => Err(HolonError::InvalidType(format!(
                "StagedReference points to a non-staged holon: {other:?}"
            ))),
        }
    }

    /// Returns a snapshot of the findings from this staged holon's latest validation outcome.
    pub fn validation_findings(&self) -> Result<Vec<CommitValidationViolation>, HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire staged holon read lock for validation findings: {error}"
            ))
        })?;

        match &*holon {
            Holon::Staged(staged_holon) => Ok(staged_holon.validation_findings().to_vec()),
            other => Err(HolonError::InvalidType(format!(
                "StagedReference points to a non-staged holon: {other:?}"
            ))),
        }
    }

    /// Retrieves a shared reference to the holon with interior mutability.
    ///
    /// # Arguments
    /// * `context` - A reference to a `TransactionContext`.
    ///
    /// # Returns
    ///  Result<Arc<RwLock<Holon>>, HolonError>
    ///
    fn get_rc_holon(&self) -> Result<Arc<RwLock<Holon>>, HolonError> {
        // Get NurseryAccess
        let nursery_access =
            self.context_handle.context().nursery_access(StagedRefAccessKey::new());

        // Retrieve the holon by its temporaryId
        let rc_holon = nursery_access.get_holon_by_id(&self.id)?;

        Ok(rc_holon)
    }

    pub fn is_in_state(
        &self,
        _context: &Arc<TransactionContext>,
        check_state: StagedState,
    ) -> Result<bool, HolonError> {
        let rc_holon = self.get_rc_holon()?;

        let holon = rc_holon
            .read()
            .map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on nursery: {}",
                    e
                ))
            })?
            .clone();
        let current_state = match holon {
            Holon::Staged(holon) => Ok(holon.get_staged_state()),
            _ => Err(HolonError::InvalidType(
                "StagedReference should point to a StagedHolon".to_string(),
            )),
        }?;
        if current_state == check_state {
            return Ok(true);
        } else {
            Ok(false)
        }
    }

    /// Returns whether this staged holon has been committed.
    ///
    /// Unlike [`Self::is_in_state`], this matches any `StagedState::Committed`
    /// without requiring the exact committed `LocalId`.
    pub fn is_committed(&self) -> Result<bool, HolonError> {
        let rc_holon = self.get_rc_holon()?;

        let holon = rc_holon
            .read()
            .map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on nursery: {}",
                    e
                ))
            })?
            .clone();
        match holon {
            Holon::Staged(holon) => {
                Ok(matches!(holon.get_staged_state(), StagedState::Committed(_)))
            }
            _ => Err(HolonError::InvalidType(
                "StagedReference should point to a StagedHolon".to_string(),
            )),
        }
    }

    // ****** Accessors ******

    /// Returns the temporary id for this staged holon.
    pub fn temporary_id(&self) -> TemporaryId {
        self.id.clone()
    }

    /// Returns this candidate's exact saved source, if any.
    /// Creates have no source identity, even when they share a key with a saved holon.
    pub fn versioned_source_id(&self) -> Result<Option<LocalId>, HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on nursery: {error}"
            ))
        })?;
        match &*holon {
            Holon::Staged(staged) => Ok(staged.versioned_source_id_ref().cloned()),
            _ => {
                Err(HolonError::InvalidType("StagedReference should point to a StagedHolon".into()))
            }
        }
    }

    /// Resolve the persisted lookup scope even when a staged edit has no published version yet.
    pub fn saved_lookup_id(&self) -> Result<Option<LocalId>, HolonError> {
        let (state, source) = self.staged_state_and_source()?;
        match state {
            StagedState::Committed(id) => Ok(Some(id)),
            StagedState::ForCreate if source.is_none() => Ok(None),
            StagedState::ForUpdate
            | StagedState::ForUpdateGraphOnly
            | StagedState::ForUpdateNewVersion
                if source.is_some() =>
            {
                Ok(source)
            }
            _ => Err(HolonError::InvalidState("Invalid staged lookup scope".into())),
        }
    }

    /// Snapshots lifecycle state and exact saved source under one lock for identity resolution.
    pub(crate) fn staged_state_and_source(
        &self,
    ) -> Result<(StagedState, Option<LocalId>), HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|error| {
            HolonError::FailedToAcquireLock(format!("Reading staged identity metadata: {error}"))
        })?;
        match &*holon {
            Holon::Staged(staged) => {
                Ok((staged.get_staged_state(), staged.versioned_source_id_ref().cloned()))
            }
            _ => {
                Err(HolonError::InvalidType("StagedReference should point to a StagedHolon".into()))
            }
        }
    }

    /// Returns the transaction id this reference is bound to.
    pub fn tx_id(&self) -> TxId {
        self.context_handle.tx_id()
    }

    /// Internal access for descriptor bootstrap lookup through the bound transaction.
    pub(crate) fn bound_context(&self) -> Arc<TransactionContext> {
        self.context_handle.context()
    }

    // Simple string representations for errors/logging
    pub fn reference_kind_string(&self) -> String {
        "StagedReference".to_string()
    }

    pub fn reference_id_string(&self) -> String {
        format!("TemporaryId={}", self.id)
    }

    /// Complete identity for associations; `reference_id_string` abbreviates for messages.
    pub fn full_reference_id_string(&self) -> String {
        format!("TemporaryId={}", self.id.0)
    }

    /// Returns the current staged lifecycle state through a read-only accessor for diagnostics.
    pub fn staged_state(&self) -> Result<StagedState, HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        match &*holon {
            Holon::Staged(staged_holon) => Ok(staged_holon.get_staged_state()),
            _ => Err(HolonError::InvalidType(
                "StagedReference should point to a StagedHolon".to_string(),
            )),
        }
    }

    /// Completes IDs after whole-workset descriptor validation, before persistence.
    /// Descriptor-incomplete bootstrap assembly is allowed earlier; retries preserve IDs.
    /// This assigns representation metadata without changing semantic membership or lifecycle.
    pub fn prepare_relationship_occurrence_ids_for_commit(&self) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;
        let source = HolonReference::Staged(self.clone());
        let mut required = Vec::new();
        // Capture names only; descriptor lookup must not retain a source lock or
        // clone every membership vector merely to test whether an entry exists.
        let authored: HashSet<_> = {
            let holon = self.get_rc_holon()?;
            let guard =
                holon.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            let Holon::Staged(staged) = &*guard else {
                return Err(HolonError::InvalidType(
                    "occurrence preparation requires a staged source".into(),
                ));
            };
            staged.staged_relationships().iter().map(|(name, _)| name).collect()
        };
        let source_type = source.holon_descriptor()?;
        let declarations = if let Some(prepared) =
            crate::descriptors::EffectiveHolonDescriptor::find_prepared(source_type.holon())?
        {
            prepared.declared_relationships()?
        } else {
            crate::descriptors::effective_relationships::effective_declared_relationships(
                &source_type,
            )?
        };
        for descriptor in declarations {
            let name = descriptor.base_relationship_name()?;
            if authored.contains(&name)
                && (descriptor.is_ordered()? || descriptor.allows_duplicates()?)
            {
                required.push(name);
            }
        }
        // Resolve every policy before taking the source lock or changing any collection.
        let holon = self.get_rc_holon()?;
        let mut guard =
            holon.write().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        match &mut *guard {
            Holon::Staged(staged) => {
                for name in required {
                    staged.prepare_relationship_occurrence_identity(&name)?;
                }
                Ok(())
            }
            _ => Err(HolonError::InvalidType(
                "occurrence preparation requires a staged source".into(),
            )),
        }
    }

    fn require_versioning_permission(&self) -> Result<(), HolonError> {
        if matches!(self.staged_state()?, StagedState::ForUpdate | StagedState::ForUpdateGraphOnly)
            && !self.holon_descriptor()?.instance_versioning_allowed_for_assembly()?
        {
            return Err(HolonError::InvalidState(format!(
                "The governing type prohibits publishing a successor of {}",
                self.reference_id_string()
            )));
        }
        Ok(())
    }

    /// The governor itself must remain exact even when the proposed descriptor
    /// supplies weaker or incomplete relationship policies.
    fn governor_edge(name: &RelationshipName) -> bool {
        *name == CoreRelationshipTypeName::DescribedBy.as_relationship_name()
    }

    fn check_governor(&self, proposed: &[HolonReference]) -> Result<(), HolonError> {
        let denied = || {
            Self::fixed_membership_error(
                &CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
            )
        };
        let existing = HolonReference::from(self)
            .get_descriptor()?
            .ok_or_else(denied)?
            .relationship_target_identity(TargetBinding::Version)?;
        for target in proposed {
            if target.relationship_target_identity(TargetBinding::Version)? != existing {
                return Err(denied());
            }
        }
        Ok(())
    }

    fn fixed_membership_error(name: &RelationshipName) -> HolonError {
        HolonError::InvalidRelationship(
            name.to_string(),
            "Membership was fixed at first Commit".into(),
        )
    }

    fn fixed_binding(
        &self,
        declaration: &RelationshipDescriptor,
    ) -> Result<Option<TargetBinding>, HolonError> {
        if self.staged_state()? == StagedState::ForCreate {
            return Ok(None);
        }
        if declaration.prepare_declared_membership_fixed()?? {
            return Ok(Some(declaration.target_binding()?));
        }
        Ok(None)
    }

    fn targets_for_binding(
        &self,
        name: &RelationshipName,
        binding: TargetBinding,
    ) -> Result<HashSet<HolonReference>, HolonError> {
        let members = self
            .related_holons(name)?
            .read()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
            .get_members()
            .clone();
        members.iter().map(|member| member.relationship_target_identity(binding)).collect()
    }

    fn relationship_mutation_policy(
        &self,
        relationship_name: &RelationshipName,
    ) -> Result<RelationshipMutationPolicy, HolonError> {
        let staged_state = self.staged_state()?;

        let source_ref = HolonReference::Staged(self.clone());
        let relationship_descriptor =
            match relationship_declaration_for_assembly(&source_ref, relationship_name.clone()) {
                Ok(descriptor) => descriptor,
                // A new holon has no descriptor until one is explicitly attached.
                // Relationship staging remains descriptor-independent at this point;
                // commit-time validation decides whether the resulting graph is valid.
                Err(HolonError::MissingDescribedBy { .. })
                    if staged_state == StagedState::ForCreate =>
                {
                    return Ok(RelationshipMutationPolicy {
                        effect: RelationshipMutationEffect::PreserveLifecycle,
                        duplicate_policy: DuplicatePolicy::Ungoverned,
                        requires_occurrence_ids: false,
                        fixed_binding: None,
                    });
                }
                Err(
                    original_error @ HolonError::DescriptorDeclarationNotFound {
                        kind: _,
                        name: _,
                        descriptor: _,
                    },
                ) => {
                    let source_descriptor = described_by_descriptor(&source_ref)?;
                    if staged_state == StagedState::ForCreate && source_descriptor.is_none() {
                        return Ok(RelationshipMutationPolicy {
                            effect: RelationshipMutationEffect::PreserveLifecycle,
                            duplicate_policy: DuplicatePolicy::Ungoverned,
                            requires_occurrence_ids: false,
                            fixed_binding: None,
                        });
                    }

                    return Err(original_error);
                }
                Err(err) => return Err(err),
            };

        let allows_duplicates = relationship_descriptor.allows_duplicates()?;
        let duplicate_policy = DuplicatePolicy::Enforced { allows_duplicates };
        let effect = if staged_state == StagedState::ForCreate {
            RelationshipMutationEffect::PreserveLifecycle
        } else {
            RelationshipMutationEffect::from_definitional(
                relationship_descriptor.is_definitional()?,
            )
        };

        Ok(RelationshipMutationPolicy {
            effect,
            duplicate_policy,
            requires_occurrence_ids: relationship_descriptor.is_ordered()? || allows_duplicates,
            fixed_binding: self.fixed_binding(&relationship_descriptor)?,
        })
    }

    /// Classifies removal from the local authored map, without saved-state fallback.
    /// An undeclared name may be discarded without changing lifecycle classification;
    /// this does not authorize persisted inverse deletion. Descriptor-resolution
    /// failures still propagate, rather than granting descriptor-independent removal.
    fn classify_relationship_removal(
        &self,
        relationship_name: &RelationshipName,
    ) -> Result<(RelationshipMutationEffect, Option<TargetBinding>), HolonError> {
        if self.staged_state()? == StagedState::ForCreate {
            return Ok((RelationshipMutationEffect::PreserveLifecycle, None));
        }
        if Self::governor_edge(relationship_name) {
            return Ok((
                RelationshipMutationEffect::PreserveLifecycle,
                Some(TargetBinding::Version),
            ));
        }

        let source_ref = HolonReference::Staged(self.clone());
        match relationship_declaration_for_assembly(&source_ref, relationship_name.clone()) {
            Ok(declaration) => Ok((
                RelationshipMutationEffect::from_definitional(declaration.is_definitional()?),
                self.fixed_binding(&declaration)?,
            )),
            Err(HolonError::DescriptorDeclarationNotFound { .. }) => {
                Ok((RelationshipMutationEffect::PreserveLifecycle, None))
            }
            Err(error) => Err(error),
        }
    }

    /// Filters add entries for a duplicate-disallowed relationship against the staged
    /// collection: exact repeats (same reference identity) are dropped as idempotent
    /// no-ops, while a same-key entry with a different identity fails with
    /// `DuplicateError`.
    ///
    /// This check sees only the staged collection, so it is authoritative for
    /// `ForCreate` sources but best-effort for `ForUpdate*` sources, whose prior
    /// relationships live in the persisted graph. Commit-time SmartLink suppression
    /// is the authoritative duplicate guard against persisted links (issue #516).
    fn filter_duplicate_disallowed_entries(
        &self,
        relationship_name: &RelationshipName,
        entries: Vec<(HolonReference, Option<MapString>)>,
    ) -> Result<Vec<(HolonReference, Option<MapString>)>, HolonError> {
        let collection_arc = self.related_holons(relationship_name)?;
        let collection = collection_arc.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on holon collection: {}",
                e
            ))
        })?;

        let mut seen_reference_ids = HashSet::new();
        let mut key_to_reference_id = HashMap::new();
        for member in collection.get_members() {
            let reference_id = member.reference_id_string();
            seen_reference_ids.insert(reference_id.clone());
            if let Some(key) = member.key()? {
                key_to_reference_id.entry(key).or_insert(reference_id);
            }
        }
        drop(collection);

        let mut filtered = Vec::new();
        for (reference, key) in entries {
            let reference_id = reference.reference_id_string();
            if seen_reference_ids.contains(&reference_id) {
                continue;
            }

            if let Some(key) = &key {
                if let Some(existing_id) = key_to_reference_id.get(key) {
                    if existing_id != &reference_id {
                        return Err(HolonError::DuplicateError(
                            relationship_name.to_string(),
                            format!(
                                "Duplicate target key '{}' resolves to non-identical references: existing {}, requested {}",
                                key.0, existing_id, reference_id
                            ),
                        ));
                    }
                }
                key_to_reference_id.insert(key.clone(), reference_id.clone());
            }

            seen_reference_ids.insert(reference_id);
            filtered.push((reference, key));
        }

        Ok(filtered)
    }

    fn related_holons_with_keys(
        holons: Vec<HolonReference>,
    ) -> Result<Vec<(HolonReference, Option<MapString>)>, HolonError> {
        holons
            .into_iter()
            .map(|h| {
                let key = h.key()?;
                Ok((h, key))
            })
            .collect()
    }

    fn add_related_holons_with_classification(
        &self,
        relationship_name: RelationshipName,
        entries: Vec<(HolonReference, Option<MapString>)>,
        policy: RelationshipMutationPolicy,
    ) -> Result<(), HolonError> {
        if let Some(binding) = policy.fixed_binding {
            let present = self.targets_for_binding(&relationship_name, binding)?;
            for (target, _) in entries {
                if !matches!(
                    policy.duplicate_policy,
                    DuplicatePolicy::Enforced { allows_duplicates: false }
                ) || !present.contains(&target.relationship_target_identity(binding)?)
                {
                    return Err(Self::fixed_membership_error(&relationship_name));
                }
            }
            return Ok(());
        }
        let entries = match policy.duplicate_policy {
            DuplicatePolicy::Enforced { allows_duplicates: false } => {
                self.filter_duplicate_disallowed_entries(&relationship_name, entries)?
            }
            DuplicatePolicy::Enforced { allows_duplicates: true } | DuplicatePolicy::Ungoverned => {
                entries
            }
        };

        if entries.is_empty() && !policy.requires_occurrence_ids {
            return Ok(());
        }

        if !entries.is_empty() && policy.effect == RelationshipMutationEffect::DefinitionalChange {
            self.require_versioning_permission()?;
        }

        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged holon: {}",
                e
            ))
        })?;

        match &mut *holon_mut {
            Holon::Staged(staged_holon) => {
                if policy.requires_occurrence_ids
                    && (!entries.is_empty()
                        || staged_holon.staged_relationships().map.contains_key(&relationship_name))
                {
                    staged_holon.prepare_relationship_occurrence_identity(&relationship_name)?;
                }
                if !entries.is_empty() {
                    staged_holon.add_related_holons_with_keys(relationship_name, entries)?;
                    policy.effect.apply(staged_holon)?;
                }
            }
            _ => {
                return Err(HolonError::InvalidType(
                    "StagedReference should point to a StagedHolon".to_string(),
                ))
            }
        }

        Ok(())
    }

    fn remove_related_holons_with_classification(
        &self,
        relationship_name: &RelationshipName,
        entries: Vec<(HolonReference, Option<MapString>)>,
        effect: RelationshipMutationEffect,
    ) -> Result<(), HolonError> {
        if entries.is_empty() {
            return Ok(());
        }
        if effect == RelationshipMutationEffect::DefinitionalChange {
            self.require_versioning_permission()?;
        }
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged holon: {}",
                e
            ))
        })?;

        match &mut *holon_mut {
            Holon::Staged(staged_holon) => {
                staged_holon.remove_related_holons_with_keys(relationship_name, entries)?;
                effect.apply(staged_holon)?;
            }
            _ => {
                return Err(HolonError::InvalidType(
                    "StagedReference should point to a StagedHolon".to_string(),
                ))
            }
        }

        Ok(())
    }

    fn add_related_holons_without_classification(
        &self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<(), HolonError> {
        let holons_with_keys = Self::related_holons_with_keys(holons)?;
        self.add_related_holons_with_classification(
            relationship_name,
            holons_with_keys,
            RelationshipMutationPolicy {
                effect: RelationshipMutationEffect::PreserveLifecycle,
                duplicate_policy: DuplicatePolicy::Ungoverned,
                requires_occurrence_ids: false,
                fixed_binding: None,
            },
        )
    }

    /// Accepts authored input while a new descriptor graph is still being assembled.
    /// Existing update candidates enforce saved relationship contracts and ignore exact
    /// replays. An unlicensed name remains authored input for Commit diagnostics.
    pub fn add_related_holons_ungoverned<T: ToRelationshipName>(
        &mut self,
        relationship_name: T,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let name = relationship_name.to_relationship_name();
        if self.staged_state()? != StagedState::ForCreate {
            if Self::governor_edge(&name) {
                return self.add_related_holons_impl(name, holons);
            }
            let mut targets = self
                .related_holons(&name)?
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
                .get_members()
                .clone();
            let additions = holons
                .into_iter()
                .filter(|target| {
                    if targets
                        .iter()
                        .any(|existing| Self::same_relationship_target(existing, target))
                    {
                        return false;
                    }
                    targets.push(target.clone());
                    true
                })
                .collect::<Vec<_>>();
            if additions.is_empty() {
                return Ok(self);
            }
            match self.relationship_mutation_policy(&name) {
                Ok(mut policy) => {
                    if policy.fixed_binding.is_none() {
                        // Assembly retains distinct authored occurrences even when their keys match.
                        policy.duplicate_policy = DuplicatePolicy::Ungoverned;
                    }
                    self.add_related_holons_with_classification(
                        name,
                        Self::related_holons_with_keys(additions)?,
                        policy,
                    )?;
                }
                Err(HolonError::DescriptorDeclarationNotFound { .. }) => {
                    // Unlicensed assembly input remains subject to Commit validation.
                    self.add_related_holons_without_classification(name, additions)?;
                }
                Err(error) => return Err(error),
            }
        } else {
            self.add_related_holons_without_classification(name, holons)?;
        }
        Ok(self)
    }

    /// Compares runtime identity, including committed handles for the same saved version.
    fn same_relationship_target(left: &HolonReference, right: &HolonReference) -> bool {
        if left == right {
            return true;
        }
        // Local saved ids are space-scoped. Compare a committed staged target
        // through a saved handle from its own space, not through raw id equality.
        match (left, right) {
            (HolonReference::Staged(staged), HolonReference::Smart(saved))
            | (HolonReference::Smart(saved), HolonReference::Staged(staged)) => {
                staged.holon_id().is_ok_and(|id| {
                    crate::SmartReference::new_from_id(
                        staged.context_handle.context().space_read_handle(),
                        id,
                    ) == *saved
                })
            }
            _ => false,
        }
    }

    fn remove_related_holons_without_classification(
        &self,
        relationship_name: &RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<(), HolonError> {
        let holons_with_keys = Self::related_holons_with_keys(holons)?;
        self.remove_related_holons_with_classification(
            relationship_name,
            holons_with_keys,
            RelationshipMutationEffect::PreserveLifecycle,
        )
    }
}

impl fmt::Display for StagedReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StagedReference({})", self.reference_id_string())
    }
}

impl ReadableHolonImpl for StagedReference {
    fn all_related_holons_impl(&self) -> Result<RelationshipMap, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        borrowed_holon.all_related_holons()
    }

    fn holon_id_impl(&self) -> Result<HolonId, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        borrowed_holon.holon_id()
    }

    fn predecessor_impl(&self) -> Result<Option<HolonReference>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let collection_arc = self.related_holons(CoreRelationshipTypeName::Predecessor)?;
        let collection = collection_arc.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on holon collection: {}",
                e
            ))
        })?;
        collection.is_accessible(AccessType::Read)?;
        let members = collection.get_members();
        if members.len() > 1 {
            return Err(HolonError::Misc(format!(
                "related_holons for PREDECESSOR returned multiple members: {:#?}",
                members
            )));
        }
        if members.is_empty() {
            Ok(None)
        } else {
            Ok(Some(members[0].clone()))
        }
    }

    fn property_value_impl(
        &self,
        property_name: &PropertyName,
    ) -> Result<Option<PropertyValue>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        borrowed_holon.property_value(property_name)
    }

    fn key_impl(&self) -> Result<Option<MapString>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        Ok(borrowed_holon.key())
    }

    fn related_holons_impl(
        &self,
        relationship_name: &RelationshipName,
    ) -> Result<crate::HolonCollectionHandle, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        holon.related_holons(relationship_name)
    }

    fn versioned_key_impl(&self) -> Result<MapString, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let holon = self.get_rc_holon()?;
        let key = holon
            .read()
            .map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on staged holon: {}",
                    e
                ))
            })?
            .versioned_key()?;

        Ok(key)
    }

    fn property_map_impl(&self) -> Result<PropertyMap, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        Ok(borrowed_holon.property_map_clone())
    }

    fn summarize_impl(&self) -> Result<String, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;
        Ok(borrowed_holon.summarize())
    }

    fn into_model_impl(&self) -> Result<HolonNodeModel, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;

        Ok(borrowed_holon.into_node_model())
    }

    fn is_accessible_impl(&self, access_type: AccessType) -> Result<(), HolonError> {
        if matches!(access_type, AccessType::Write) {
            self.bound_context().ensure_staging_allowed()?;
        }
        let rc_holon = self.get_rc_holon()?;
        let holon = rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;
        holon.is_accessible(access_type)?;

        Ok(())
    }

    fn is_committed_source_impl(&self) -> Result<bool, HolonError> {
        self.is_committed()
    }

    fn holon_reference_impl(&self) -> HolonReference {
        self.into()
    }
}

impl WritableHolonImpl for StagedReference {
    fn add_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        if self.staged_state()? != StagedState::ForCreate && Self::governor_edge(&relationship_name)
        {
            if !holons.is_empty() {
                self.check_governor(&holons)?;
            }
            return Ok(self);
        }
        let policy = self.relationship_mutation_policy(&relationship_name)?;
        // Precompute keys before taking the holon write lock to avoid re-entrant locking on self-edges.
        let holons_with_keys = Self::related_holons_with_keys(holons)?;

        self.add_related_holons_with_classification(relationship_name, holons_with_keys, policy)?;

        Ok(self)
    }

    fn remove_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let (effect, binding) = self.classify_relationship_removal(&relationship_name)?;
        if let Some(binding) = binding {
            let present = self.targets_for_binding(&relationship_name, binding)?;
            for target in holons {
                if present.contains(&target.relationship_target_identity(binding)?) {
                    return Err(Self::fixed_membership_error(&relationship_name));
                }
            }
            return Ok(self);
        }
        if holons.is_empty() {
            return Ok(self);
        }
        let present = self.related_holons(&relationship_name)?.read()?.get_members().clone();
        // Remove the stored representation so both the collection and its delta
        // address the same exact version, including a saved-backed staged alias.
        let requested = holons
            .iter()
            .map(|target| target.relationship_target_identity(TargetBinding::Version))
            .collect::<Result<HashSet<_>, _>>()?;
        let mut holons = Vec::new();
        for member in present {
            if requested.contains(&member.relationship_target_identity(TargetBinding::Version)?) {
                holons.push(member);
            }
        }
        let holons_with_keys = Self::related_holons_with_keys(holons)?;
        info!(
            "Removing {:?} related holons from relationship: {:?}",
            holons_with_keys.len(),
            relationship_name
        );
        self.remove_related_holons_with_classification(
            &relationship_name,
            holons_with_keys,
            effect,
        )?;

        Ok(self)
    }

    fn with_property_value_impl(
        &mut self,
        property: PropertyName,
        value: BaseValue,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        if self.property_value(&property)?.as_ref() == Some(&value) {
            return Ok(self);
        }
        self.require_versioning_permission()?;
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged holon: {}",
                e
            ))
        })?;

        holon_mut.with_property_value(property, value)?;

        Ok(self)
    }

    fn remove_property_value_impl(&mut self, name: PropertyName) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        if self.property_value(&name)?.is_none() {
            return Ok(self);
        }
        self.require_versioning_permission()?;
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged holon: {}",
                e
            ))
        })?;
        holon_mut.remove_property_value(&name)?;

        Ok(self)
    }

    fn with_descriptor_impl(
        &mut self,
        descriptor_reference: HolonReference,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        if self.staged_state()? != StagedState::ForCreate {
            return self.check_governor(std::slice::from_ref(&descriptor_reference));
        }
        let existing_descriptor_option = HolonReference::from(&*self).get_descriptor()?;
        if existing_descriptor_option
            .as_ref()
            .map(|existing| existing.relationship_target_identity(TargetBinding::Version))
            .transpose()?
            .as_ref()
            == Some(&descriptor_reference.relationship_target_identity(TargetBinding::Version)?)
        {
            return self.ensure_current_space_ownership();
        }

        if let Some(existing_descriptor) = existing_descriptor_option {
            // Remove the current descriptor edge
            self.remove_related_holons_without_classification(
                &CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
                vec![existing_descriptor.clone()],
            )?;
        }

        self.add_related_holons_with_classification(
            CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
            Self::related_holons_with_keys(vec![descriptor_reference])?,
            RelationshipMutationPolicy {
                effect: RelationshipMutationEffect::PreserveLifecycle,
                duplicate_policy: DuplicatePolicy::Ungoverned,
                requires_occurrence_ids: false,
                fixed_binding: None,
            },
        )?;

        self.ensure_current_space_ownership()?;

        Ok(())
    }

    fn with_predecessor_impl(
        &mut self,
        predecessor_reference_option: Option<HolonReference>, // None passed just removes predecessor
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;
        let existing_predecessor_option = self.clone().predecessor()?;
        if let Some(predecessor) = existing_predecessor_option {
            self.remove_related_holons_without_classification(
                &CoreRelationshipTypeName::Predecessor.as_relationship_name(),
                vec![predecessor.clone()],
            )?;
        }
        if let Some(predecessor_reference) = predecessor_reference_option {
            self.add_related_holons_without_classification(
                CoreRelationshipTypeName::Predecessor.as_relationship_name(),
                vec![predecessor_reference.clone()],
            )?;
        }

        Ok(())
    }
}

impl ToHolonCloneModel for StagedReference {
    fn holon_clone_model(&self) -> Result<HolonCloneModel, HolonError> {
        self.is_accessible(AccessType::Clone)?;
        // Preserve in-progress authored state; descriptors may be attached later.
        self.raw_holon_clone_model()
    }
}

impl StagedReference {
    /// Returns this reference's unnormalized source state for reference-level
    /// clone-model construction.
    pub(crate) fn raw_holon_clone_model(&self) -> Result<HolonCloneModel, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let holon_clone_model = rc_holon
            .read()
            .map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on staged holon: {}",
                    e
                ))
            })?
            .holon_clone_model();

        Ok(holon_clone_model)
    }
}

// ---------- StagedReference equality ----------
//
// Staged holons are transaction-scoped, so the combination of (tx_id, TemporaryId)
// is the stable identity.
impl PartialEq for StagedReference {
    fn eq(&self, other: &Self) -> bool {
        self.context_handle.tx_id() == other.context_handle.tx_id() && self.id == other.id
    }
}

impl Eq for StagedReference {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core_shared_objects::{holon::HolonState, StagedHolon},
        descriptors::test_support::{
            build_context, build_context_with_saved_holons, core_holon_type_name,
            new_declared_relationship_descriptor_holon, new_descriptor_holon,
            new_holon_type_descriptor, new_relationship_descriptor_holon, new_test_holon,
        },
        reference_layer::WritableHolon,
    };
    use core_types::{
        CommitValidationViolationKind, LocalId, ValidationSeverity, ValidationSubjectPath,
    };
    use type_names::{CoreHolonTypeName, CorePropertyTypeName};

    fn validation_finding() -> CommitValidationViolation {
        CommitValidationViolation {
            kind: CommitValidationViolationKind::NoDescriptor,
            rule_key: None,
            severity: ValidationSeverity::Error,
            subject: ValidationSubjectPath::Holon { holon_identity: "subject".into() },
            descriptor_identity: None,
            message: "Attach a governing descriptor".into(),
        }
    }

    fn validation_reference_in_state(
        context: &Arc<TransactionContext>,
        staged_state: StagedState,
        holon_state: HolonState,
    ) -> Result<StagedReference, HolonError> {
        let staged = context.mutation().stage_new_holon(new_test_holon(context, "subject")?)?;
        let rc_holon = staged.get_rc_holon()?;
        let mut holon = rc_holon.write().expect("test holon lock");
        let Holon::Staged(original) = &*holon else {
            unreachable!("stage_new_holon produces a StagedHolon");
        };
        // Restore each lifecycle state directly so these facade tests do not depend on
        // descriptor setup or persistence to exercise the complete state matrix.
        // Preserve staged content and metadata, including the key indexed by the nursery.
        let restored = StagedHolon::from_parts(
            original.version().clone(),
            holon_state,
            staged_state,
            ValidationState::NoDescriptor,
            vec![validation_finding()],
            original.property_map().clone(),
            original.staged_relationships().clone(),
            original.original_id_ref().cloned(),
            original.versioned_source_id_ref().cloned(),
            original.touched_relationship_names().clone(),
            original.pending_relationship_deltas().clone(),
            original.relationship_commit_scope(),
        );
        *holon = Holon::Staged(restored);
        Ok(staged)
    }

    #[test]
    fn validation_facade_classifies_and_replaces_live_outcomes() -> Result<(), HolonError> {
        for state in [
            StagedState::ForCreate,
            StagedState::ForUpdate,
            StagedState::ForUpdateGraphOnly,
            StagedState::ForUpdateNewVersion,
        ] {
            for holon_state in [HolonState::Mutable, HolonState::Immutable] {
                let context = build_context();
                let staged = validation_reference_in_state(&context, state.clone(), holon_state)?;
                assert!(staged.is_live_validation_candidate()?);
                assert_eq!(staged.validation_state()?, ValidationState::NoDescriptor);
                assert_eq!(staged.validation_findings()?, vec![validation_finding()]);

                staged.replace_validation_outcome(ValidationState::Validated, Vec::new())?;
                assert_eq!(staged.validation_state()?, ValidationState::Validated);
                assert!(staged.validation_findings()?.is_empty());
                // A previous successful assessment does not remove a live candidate.
                assert!(staged.is_live_validation_candidate()?);

                staged.replace_validation_outcome(
                    ValidationState::Invalid,
                    vec![validation_finding()],
                )?;
                assert_eq!(staged.validation_state()?, ValidationState::Invalid);
                assert_eq!(staged.validation_findings()?, vec![validation_finding()]);
                assert_eq!(staged.staged_state()?, state);
            }
        }
        Ok(())
    }

    #[test]
    fn validation_facade_excludes_terminal_states_and_preserves_refused_outcomes(
    ) -> Result<(), HolonError> {
        for state in [StagedState::Abandoned, StagedState::Committed(LocalId(vec![1]))] {
            for holon_state in [HolonState::Mutable, HolonState::Immutable] {
                let context = build_context();
                let staged = validation_reference_in_state(&context, state.clone(), holon_state)?;
                let before = staged.get_rc_holon()?.read().expect("test holon lock").clone();

                assert!(!staged.is_live_validation_candidate()?);
                assert!(matches!(
                    staged.replace_validation_outcome(ValidationState::Validated, Vec::new()),
                    Err(HolonError::NotAccessible(..))
                ));
                assert_eq!(staged.validation_state()?, ValidationState::NoDescriptor);
                assert_eq!(staged.validation_findings()?, vec![validation_finding()]);
                assert_eq!(*staged.get_rc_holon()?.read().expect("test holon lock"), before);
            }
        }
        Ok(())
    }

    fn force_staged_reference_for_update(
        context: &Arc<TransactionContext>,
        staged_reference: &StagedReference,
    ) -> Result<(), HolonError> {
        let rc_holon = staged_reference.get_holon_to_commit(context)?;
        let clone_model = {
            let holon = rc_holon.read().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on staged holon: {}",
                    e
                ))
            })?;
            holon.holon_clone_model()
        };
        let update_holon =
            StagedHolon::new_for_update_from_clone_model(clone_model, LocalId(vec![1, 2, 3]))?;

        let mut holon = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged holon: {}",
                e
            ))
        })?;
        *holon = Holon::Staged(update_holon);

        Ok(())
    }

    fn staged_relationship_descriptor(
        context: &Arc<TransactionContext>,
        relationship_name: &str,
        is_definitional: Option<bool>,
    ) -> Result<(StagedReference, StagedReference), HolonError> {
        let source_type = new_holon_type_descriptor(context, "source-type", "SourceType")?;
        let target_type = new_holon_type_descriptor(context, "target-type", "TargetType")?;
        let staged_source_type = context.mutation().stage_new_holon(source_type)?;
        let staged_target_type = context.mutation().stage_new_holon(target_type)?;

        let relationship_descriptor = if let Some(is_definitional) = is_definitional {
            let mut relationship_descriptor = new_declared_relationship_descriptor_holon(
                context,
                "relationship-descriptor",
                relationship_name,
                staged_source_type.clone().into(),
                staged_target_type.clone().into(),
            )?;
            relationship_descriptor
                .with_property_value(CorePropertyTypeName::IsDefinitional, is_definitional)?;
            relationship_descriptor
        } else {
            let mut relationship_descriptor = new_declared_relationship_descriptor_holon(
                context,
                "relationship-descriptor",
                relationship_name,
                staged_source_type.clone().into(),
                staged_target_type.clone().into(),
            )?;
            relationship_descriptor
                .remove_property_value(CorePropertyTypeName::AllowsDuplicates)?;
            relationship_descriptor
        };
        let staged_relationship_descriptor =
            context.mutation().stage_new_holon(relationship_descriptor)?;

        let mut staged_source_type = staged_source_type;
        staged_source_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![staged_relationship_descriptor.into()],
        )?;

        Ok((staged_source_type, staged_target_type))
    }

    fn staged_relationship_descriptor_with_invalid_is_definitional(
        context: &Arc<TransactionContext>,
        relationship_name: &str,
    ) -> Result<(StagedReference, StagedReference), HolonError> {
        let source_type = new_holon_type_descriptor(context, "source-type", "SourceType")?;
        let target_type = new_holon_type_descriptor(context, "target-type", "TargetType")?;
        let staged_source_type = context.mutation().stage_new_holon(source_type)?;
        let staged_target_type = context.mutation().stage_new_holon(target_type)?;

        let mut relationship_descriptor = new_declared_relationship_descriptor_holon(
            context,
            "relationship-descriptor",
            relationship_name,
            staged_source_type.clone().into(),
            staged_target_type.clone().into(),
        )?;
        relationship_descriptor
            .with_property_value(CorePropertyTypeName::IsDefinitional, "not-a-boolean")?;
        let staged_relationship_descriptor =
            context.mutation().stage_new_holon(relationship_descriptor)?;

        let mut staged_source_type = staged_source_type;
        staged_source_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![staged_relationship_descriptor.into()],
        )?;

        Ok((staged_source_type, staged_target_type))
    }

    fn staged_relationship_descriptor_with_metadata(
        context: &Arc<TransactionContext>,
        relationship_name: &str,
        is_definitional: Option<BaseValue>,
        allows_duplicates: Option<BaseValue>,
    ) -> Result<(StagedReference, StagedReference), HolonError> {
        let source_type = new_holon_type_descriptor(context, "source-type", "SourceType")?;
        let target_type = new_holon_type_descriptor(context, "target-type", "TargetType")?;
        let staged_source_type = context.mutation().stage_new_holon(source_type)?;
        let staged_target_type = context.mutation().stage_new_holon(target_type)?;

        let mut relationship_descriptor = new_declared_relationship_descriptor_holon(
            context,
            "relationship-descriptor",
            relationship_name,
            staged_source_type.clone().into(),
            staged_target_type.clone().into(),
        )?;
        relationship_descriptor.remove_property_value(CorePropertyTypeName::IsDefinitional)?;
        relationship_descriptor.remove_property_value(CorePropertyTypeName::AllowsDuplicates)?;
        if let Some(is_definitional) = is_definitional {
            relationship_descriptor.with_property_value_impl(
                CorePropertyTypeName::IsDefinitional.as_property_name(),
                is_definitional,
            )?;
        }
        if let Some(allows_duplicates) = allows_duplicates {
            relationship_descriptor.with_property_value_impl(
                CorePropertyTypeName::AllowsDuplicates.as_property_name(),
                allows_duplicates,
            )?;
        }
        let staged_relationship_descriptor =
            context.mutation().stage_new_holon(relationship_descriptor)?;

        let mut staged_source_type = staged_source_type;
        staged_source_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![staged_relationship_descriptor.into()],
        )?;

        Ok((staged_source_type, staged_target_type))
    }

    struct RelationshipPairFixture {
        source_type: StagedReference,
        target_type: StagedReference,
    }

    fn relationship_pair_fixture(
        context: &Arc<TransactionContext>,
    ) -> Result<RelationshipPairFixture, HolonError> {
        let declared_type = context.mutation().stage_new_holon(new_descriptor_holon(
            context,
            "DeclaredRelationshipType.RelationshipType",
            &core_holon_type_name(CoreHolonTypeName::DeclaredRelationshipType),
            "Relationship",
        )?)?;
        let inverse_type = context.mutation().stage_new_holon(new_descriptor_holon(
            context,
            "InverseRelationshipType.RelationshipType",
            &core_holon_type_name(CoreHolonTypeName::InverseRelationshipType),
            "Relationship",
        )?)?;
        let mut source_type = context.mutation().stage_new_holon(new_holon_type_descriptor(
            context,
            "book-type",
            "BookType",
        )?)?;
        let mut target_type = context.mutation().stage_new_holon(new_holon_type_descriptor(
            context,
            "person-type",
            "PersonType",
        )?)?;
        let mut declared =
            context.mutation().stage_new_holon(new_relationship_descriptor_holon(
                context,
                "authored-by",
                "AuthoredBy",
                HolonReference::from(&source_type),
                HolonReference::from(&target_type),
            )?)?;
        let mut inverse = context.mutation().stage_new_holon(new_relationship_descriptor_holon(
            context,
            "authors",
            "Authors",
            HolonReference::from(&target_type),
            HolonReference::from(&source_type),
        )?)?;

        declared.add_related_holons_ungoverned(
            CoreRelationshipTypeName::Extends,
            vec![declared_type.clone().into()],
        )?;
        // The declaration itself is a holon too: bind its meta-type before
        // exercising descriptor-level relationship availability.
        declared.with_descriptor(HolonReference::from(&declared_type))?;
        inverse.add_related_holons_ungoverned(
            CoreRelationshipTypeName::Extends,
            vec![inverse_type.into()],
        )?;
        declared.add_related_holons_ungoverned(
            CoreRelationshipTypeName::HasInverse,
            vec![(&inverse).into()],
        )?;
        inverse.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InverseOf,
            vec![(&declared).into()],
        )?;
        source_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![(&declared).into()],
        )?;
        target_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::TargetOf,
            vec![(&declared).into()],
        )?;

        Ok(RelationshipPairFixture { source_type, target_type })
    }

    fn staged_update_source(
        context: &Arc<TransactionContext>,
        source_descriptor: StagedReference,
    ) -> Result<StagedReference, HolonError> {
        let source = new_test_holon(context, "source-instance")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        staged_source.with_descriptor(source_descriptor.into())?;
        force_staged_reference_for_update(context, &staged_source)?;
        Ok(staged_source)
    }

    #[test]
    fn attachment_default_writes_promote_updates_and_repeat_attempts_do_not(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let mut descriptor = new_holon_type_descriptor(&context, "defaults-type", "DefaultsType")?;
        let mut property = new_descriptor_holon(&context, "enabled", "Enabled", "Property")?;
        property
            .with_property_value(CorePropertyTypeName::IsValueRequired, true)?
            .with_property_value(CorePropertyTypeName::DefaultValue, false)?;
        descriptor.add_related_holons(
            CoreRelationshipTypeName::InstanceProperties,
            vec![context.mutation().stage_new_holon(property)?.into()],
        )?;
        let descriptor = context.mutation().stage_new_holon(descriptor)?;
        let mut source = staged_update_source(&context, descriptor.clone())?;
        let before = source.raw_holon_clone_model()?.properties;
        source.populate_defaults()?;
        source.populate_defaults()?;
        source.with_descriptor(descriptor.clone().into())?;
        assert_eq!(source.raw_holon_clone_model()?.properties, before);
        assert_eq!(source.staged_state()?, StagedState::ForUpdate);
        // Reattachment preserves the descriptor edge while still attempting defaults.
        source.remove_property_value("Enabled")?;
        force_staged_reference_for_update(&context, &source)?;
        source.with_descriptor(descriptor.into())?;
        assert_eq!(source.staged_state()?, StagedState::ForUpdateNewVersion);
        assert_eq!(
            source.property_value("Enabled")?,
            Some(BaseValue::BooleanValue(base_types::MapBoolean(false)))
        );
        Ok(())
    }

    fn staged_target(
        context: &Arc<TransactionContext>,
        key: &str,
    ) -> Result<StagedReference, HolonError> {
        context.mutation().stage_new_holon(new_test_holon(context, key)?)
    }

    #[test]
    fn predecessor_edits_keep_existing_mutation_classification() -> Result<(), HolonError> {
        for generic in [false, true] {
            let context = build_context_with_saved_holons(
                vec![crate::core_shared_objects::holon::SavedHolon::new(
                    LocalId(vec![1, 2, 3]),
                    PropertyMap::new(),
                    None,
                    base_types::MapInteger(1),
                )],
                std::collections::HashMap::new(),
            );
            let (descriptor, _) =
                staged_relationship_descriptor(&context, "Predecessor", Some(true))?;
            let mut candidate = staged_update_source(&context, descriptor)?;
            let source = crate::SmartReference::new_from_id(
                context.space_read_handle(),
                HolonId::Local(LocalId(vec![1, 2, 3])),
            );
            {
                let handle = candidate.get_rc_holon()?;
                let mut holon = handle.write().unwrap();
                let Holon::Staged(staged) = &mut *holon else { panic!("staged candidate") };
                staged.record_staging_predecessor(source.clone())?;
            }
            assert_eq!(candidate.staged_state()?, StagedState::ForUpdate);
            assert_eq!(candidate.predecessor()?, Some(source.clone().into()));
            if generic {
                candidate.remove_related_holons(
                    CoreRelationshipTypeName::Predecessor,
                    vec![source.into()],
                )?;
                assert_eq!(candidate.staged_state()?, StagedState::ForUpdateNewVersion);
            } else {
                candidate.with_predecessor(None)?;
                assert_eq!(candidate.staged_state()?, StagedState::ForUpdate);
            }
            let holon = candidate.get_rc_holon()?;
            let holon = holon.read().unwrap();
            let Holon::Staged(staged) = &*holon else { panic!("staged candidate") };
            assert!(staged
                .touched_relationship_names()
                .contains(&CoreRelationshipTypeName::Predecessor.as_relationship_name()));
        }
        Ok(())
    }

    #[test]
    fn non_versionable_updates_refuse_definitional_edits_and_allow_graph_edits(
    ) -> Result<(), HolonError> {
        for is_definitional in [false, true] {
            let context = build_context();
            let (mut descriptor, _) =
                staged_relationship_descriptor(&context, "AuthoredBy", Some(is_definitional))?;
            descriptor
                .with_property_value(CorePropertyTypeName::InstanceVersioningAllowed, false)?;
            let mut source = staged_update_source(&context, descriptor)?;
            let target = staged_target(&context, "target")?;
            let result = source.add_related_holons("AuthoredBy", vec![target.into()]);
            if is_definitional {
                assert!(
                    matches!(result, Err(HolonError::InvalidState(message)) if message.contains("prohibits publishing"))
                );
                assert_eq!(source.staged_state()?, StagedState::ForUpdate);
                assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 0);
            } else {
                result?;
                assert_eq!(source.staged_state()?, StagedState::ForUpdateGraphOnly);
                assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 1);
            }
        }
        Ok(())
    }

    #[test]
    fn saved_descriptor_replacement_is_refused_and_exact_reattachment_is_a_noop(
    ) -> Result<(), HolonError> {
        for graph_only in [false, true] {
            let context = build_context();
            let (descriptor, target_type) =
                staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
            let mut source = staged_update_source(&context, descriptor.clone())?;
            if graph_only {
                source.add_related_holons("AuthoredBy", vec![target_type.clone().into()])?;
            }
            let state = source.staged_state()?;
            let properties = source.raw_holon_clone_model()?.properties;
            let edge = source.related_holons(CoreRelationshipTypeName::DescribedBy)?;
            source.with_descriptor(descriptor.clone().into())?;
            source.add_related_holons(
                CoreRelationshipTypeName::DescribedBy,
                vec![descriptor.clone().into(), descriptor.into()],
            )?;
            assert_eq!(source.staged_state()?, state);
            assert!(same_collection(
                &edge,
                &source.related_holons(CoreRelationshipTypeName::DescribedBy)?
            ));

            assert!(matches!(
                source.with_descriptor(target_type.into()),
                Err(HolonError::InvalidRelationship(..))
            ));
            assert_eq!(source.staged_state()?, state);
            assert_eq!(source.raw_holon_clone_model()?.properties, properties);
            assert!(same_collection(
                &edge,
                &source.related_holons(CoreRelationshipTypeName::DescribedBy)?
            ));
            assert_eq!(relationship_member_count(&source, "DescribedBy")?, 1);
        }
        Ok(())
    }

    fn ownership_fixture(
        owners: &[u8],
        is_definitional: Option<bool>,
    ) -> (Arc<TransactionContext>, crate::SmartReference) {
        use crate::core_shared_objects::holon::SavedHolon;
        use std::collections::HashMap;

        let id = |byte| HolonId::Local(LocalId(vec![byte]));
        let holons = [
            (210, "current-space", "HolonSpace"),
            (211, "original-space", "HolonSpace"),
            (212, "owned-type", "OwnedType"),
            (213, "owned-by", "OwnedBy"),
            (214, "DeclaredRelationshipType.RelationshipType", "DeclaredRelationshipType"),
            (215, "saved-source", "SavedSource"),
            (216, "related-to", "RelatedTo"),
            (217, "described-by", "DescribedBy"),
        ]
        .into_iter()
        .map(|(byte, key, name)| {
            let mut properties = PropertyMap::new();
            properties.insert(
                CorePropertyTypeName::Key.as_property_name(),
                BaseValue::StringValue(MapString(key.into())),
            );
            properties.insert(
                CorePropertyTypeName::TypeName.as_property_name(),
                BaseValue::StringValue(MapString(name.into())),
            );
            let flag = match byte {
                213 => is_definitional,
                217 => Some(true),
                _ => Some(false),
            };
            if let Some(flag) = flag {
                properties.insert(
                    CorePropertyTypeName::IsDefinitional.as_property_name(),
                    BaseValue::BooleanValue(base_types::MapBoolean(flag)),
                );
            }
            properties.insert(
                CorePropertyTypeName::IsOrdered.as_property_name(),
                BaseValue::BooleanValue(base_types::MapBoolean(false)),
            );
            properties.insert(
                CorePropertyTypeName::AllowsDuplicates.as_property_name(),
                BaseValue::BooleanValue(base_types::MapBoolean(false)),
            );
            properties.insert(
                CorePropertyTypeName::MembershipFixedAtFirstCommit.as_property_name(),
                BaseValue::BooleanValue(base_types::MapBoolean(byte == 213 || byte == 217)),
            );
            SavedHolon::new(LocalId(vec![byte]), properties, None, base_types::MapInteger(1))
        })
        .collect();
        let relationships = HashMap::from([
            ((id(215), "DescribedBy".to_relationship_name()), vec![id(212)]),
            (
                (id(215), "OwnedBy".to_relationship_name()),
                owners.iter().map(|byte| id(*byte)).collect(),
            ),
            (
                (id(212), "InstanceRelationships".to_relationship_name()),
                vec![id(213), id(216), id(217)],
            ),
            ((id(213), "Extends".to_relationship_name()), vec![id(214)]),
            ((id(216), "Extends".to_relationship_name()), vec![id(214)]),
            ((id(217), "Extends".to_relationship_name()), vec![id(214)]),
        ]);
        let context = build_context_with_saved_holons(holons, relationships);
        context.set_space_holon_id(id(210)).expect("current space");
        let saved = crate::SmartReference::new_from_id(context.space_read_handle(), id(215));
        (context, saved)
    }

    fn owner_ids(reference: &HolonReference) -> Result<Vec<HolonId>, HolonError> {
        let collection = reference.related_holons(CoreRelationshipTypeName::OwnedBy)?;
        let owners = collection.read().expect("ownership snapshot").get_members().clone();
        owners.iter().map(ReadableHolon::holon_id).collect()
    }

    #[test]
    fn update_retains_established_ownership_under_a_different_designated_space(
    ) -> Result<(), HolonError> {
        for owners in [&[211][..], &[210, 211][..], &[210, 210][..]] {
            let (context, saved) = ownership_fixture(owners, Some(true));
            let original = HolonReference::from(saved.clone());
            let before = original.into_model()?.property_map;
            let original_owners = owner_ids(&original)?;
            let mut staged = context.mutation().stage_new_version(saved)?;
            assert_eq!(staged.staged_state()?, StagedState::ForUpdate);
            staged.with_descriptor(original.get_descriptor()?.expect("saved descriptor"))?;
            assert_eq!(staged.staged_state()?, StagedState::ForUpdate);
            assert_eq!(owner_ids(&HolonReference::from(&staged))?, original_owners);
            assert_eq!(staged.versioned_source_id()?, Some(LocalId(vec![215])));
            assert_eq!(staged.into_model()?.property_map, before);
            assert_eq!(owner_ids(&original)?, original_owners);
            assert_eq!(original.into_model()?.property_map, before);
            staged.ensure_current_space_ownership()?;
            assert_eq!(owner_ids(&HolonReference::from(&staged))?, original_owners);
        }
        Ok(())
    }

    #[test]
    fn ownership_stamping_and_foreign_targets_preserve_current_owner_update_scope(
    ) -> Result<(), HolonError> {
        let (context, saved) = ownership_fixture(&[210], Some(true));
        let original = HolonReference::from(saved.clone());
        let mut staged = context.mutation().stage_new_version(saved)?;
        let ownership = staged.related_holons(CoreRelationshipTypeName::OwnedBy)?;
        staged.ensure_current_space_ownership()?;
        assert_eq!(staged.staged_state()?, StagedState::ForUpdate);
        assert!(same_collection(
            &ownership,
            &staged.related_holons(CoreRelationshipTypeName::OwnedBy)?
        ));

        let (foreign_context, foreign) = ownership_fixture(&[211], Some(true));
        let foreign = HolonReference::from(foreign);
        let foreign_owners = owner_ids(&foreign)?;
        // Saved references may be relationship targets without staging or stamping them.
        staged.add_related_holons("RelatedTo", vec![foreign.clone()])?;
        staged.ensure_current_space_ownership()?;
        assert_eq!(staged.staged_state()?, StagedState::ForUpdateGraphOnly);
        assert_eq!(owner_ids(&foreign)?, foreign_owners);
        assert!(foreign_context.staged_references()?.is_empty());
        assert_eq!(owner_ids(&original)?, vec![HolonId::Local(LocalId(vec![210]))]);
        Ok(())
    }

    #[test]
    fn independent_clone_replaces_foreign_ownership_and_remains_for_create(
    ) -> Result<(), HolonError> {
        let (context, saved) = ownership_fixture(&[211], Some(true));
        let original = HolonReference::from(saved);
        let clone = context.mutation().stage_new_from_clone(original.clone(), "clone".into())?;
        assert_eq!(clone.staged_state()?, StagedState::ForCreate);
        assert_eq!(
            owner_ids(&HolonReference::from(clone))?,
            vec![HolonId::Local(LocalId(vec![210]))]
        );
        assert_eq!(owner_ids(&original)?, vec![HolonId::Local(LocalId(vec![211]))]);
        Ok(())
    }

    #[test]
    fn assembly_updates_account_only_for_new_targets() -> Result<(), HolonError> {
        for is_definitional in [false, true] {
            let context = build_context();
            let (descriptor, _) =
                staged_relationship_descriptor(&context, "AuthoredBy", Some(is_definitional))?;
            let mut source = staged_update_source(&context, descriptor)?;
            let existing = staged_target(&context, "existing-target")?;
            let added = staged_target(&context, "added-target")?;
            source.add_related_holons("AuthoredBy", vec![existing.clone().into()])?;
            force_staged_reference_for_update(&context, &source)?;
            let properties = source.raw_holon_clone_model()?.properties;

            source.add_related_holons_ungoverned(
                "AuthoredBy",
                vec![existing.clone().into(), existing.clone().into()],
            )?;
            assert_eq!(source.staged_state()?, StagedState::ForUpdate);
            assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 1);

            for _ in 0..2 {
                source.add_related_holons_ungoverned(
                    "AuthoredBy",
                    vec![existing.clone().into(), added.clone().into(), added.clone().into()],
                )?;
                assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 2);
                assert_eq!(
                    source.staged_state()?,
                    if is_definitional {
                        StagedState::ForUpdateNewVersion
                    } else {
                        StagedState::ForUpdateGraphOnly
                    }
                );
                assert_eq!(source.raw_holon_clone_model()?.properties, properties);
            }
        }
        Ok(())
    }

    #[test]
    fn assembly_updates_refuse_unresolved_classification_before_mutating() -> Result<(), HolonError>
    {
        for metadata in [None, Some(BaseValue::StringValue(MapString("invalid".into())))] {
            let context = build_context();
            let (descriptor, _) = staged_relationship_descriptor_with_metadata(
                &context,
                "AuthoredBy",
                metadata,
                Some(BaseValue::BooleanValue(base_types::MapBoolean(false))),
            )?;
            let mut source = staged_update_source(&context, descriptor)?;
            let target = staged_target(&context, "target")?;
            assert!(source
                .add_related_holons_ungoverned("AuthoredBy", vec![target.clone().into()])
                .is_err());
            assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 0);
            assert_eq!(source.staged_state()?, StagedState::ForUpdate);
            source.add_related_holons_ungoverned("Unknown", vec![target.into()])?;
            assert_eq!(source.staged_state()?, StagedState::ForUpdate);
        }
        Ok(())
    }

    fn relationship_member_count(
        source: &StagedReference,
        relationship_name: &str,
    ) -> Result<usize, HolonError> {
        let collection = source.related_holons(relationship_name)?;
        let count = collection.read().unwrap().get_members().len();
        Ok(count)
    }

    #[test]
    fn is_committed_matches_any_committed_local_id() -> Result<(), HolonError> {
        let context = build_context();
        let staged = context.mutation().stage_new_holon(new_test_holon(&context, "commit-me")?)?;

        assert!(!staged.is_committed()?);

        let rc_holon = staged.get_holon_to_commit(&context)?;
        {
            let mut holon = rc_holon.write().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire write lock on staged holon: {}",
                    e
                ))
            })?;
            match &mut *holon {
                Holon::Staged(staged_holon) => staged_holon.to_committed(LocalId(vec![4, 5, 6]))?,
                _ => unreachable!("stage_new_holon produces a StagedHolon"),
            }
        }

        assert!(staged.is_committed()?);
        assert!(staged.is_in_state(&context, StagedState::Committed(LocalId(vec![4, 5, 6])))?);

        Ok(())
    }

    #[test]
    fn undescribed_for_create_relationship_mutation_is_ungoverned() -> Result<(), HolonError> {
        let context = build_context();
        let source = new_test_holon(&context, "new-source")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        let target = staged_target(&context, "new-target")?;

        staged_source.add_related_holons("UndeclaredRelationship", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 1);
        Ok(())
    }

    #[test]
    fn described_for_create_unknown_relationship_errors_before_mutation() -> Result<(), HolonError>
    {
        let context = build_context();
        let source_descriptor = context.mutation().stage_new_holon(new_holon_type_descriptor(
            &context,
            "source-type",
            "SourceType",
        )?)?;
        let source = new_test_holon(&context, "new-source")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        staged_source.with_descriptor(source_descriptor.into())?;
        let target = staged_target(&context, "new-target")?;

        let result =
            staged_source.add_related_holons("UndeclaredRelationship", vec![target.into()]);

        assert!(matches!(
            result,
            Err(HolonError::DescriptorDeclarationNotFound { kind, name, .. })
                if kind == "relationship" && name == "UndeclaredRelationship"
        ));
        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 0);
        Ok(())
    }

    #[test]
    fn ungoverned_add_appends_described_for_create_unresolved_relationship(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let source_descriptor = context.mutation().stage_new_holon(new_holon_type_descriptor(
            &context,
            "source-type",
            "SourceType",
        )?)?;
        let source = new_test_holon(&context, "new-source")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        staged_source.with_descriptor(source_descriptor.into())?;
        let target = staged_target(&context, "new-target")?;

        let ordinary_result =
            staged_source.add_related_holons("UndeclaredRelationship", vec![target.clone().into()]);
        assert!(matches!(
            ordinary_result,
            Err(HolonError::DescriptorDeclarationNotFound { kind, name, .. })
                if kind == "relationship" && name == "UndeclaredRelationship"
        ));
        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 0);

        staged_source
            .add_related_holons_ungoverned("UndeclaredRelationship", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 1);
        assert!(staged_source.is_in_state(&context, StagedState::ForCreate)?);
        Ok(())
    }

    #[test]
    fn for_create_remove_skips_descriptor_classification_after_descriptor_added(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let source_descriptor = context.mutation().stage_new_holon(new_holon_type_descriptor(
            &context,
            "source-type",
            "SourceType",
        )?)?;
        let source = new_test_holon(&context, "new-source")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        let target = staged_target(&context, "new-target")?;

        staged_source
            .add_related_holons_ungoverned("UndeclaredRelationship", vec![target.clone().into()])?;
        staged_source.with_descriptor(source_descriptor.into())?;
        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 1);

        staged_source.remove_related_holons("UndeclaredRelationship", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "UndeclaredRelationship")?, 0);
        assert!(staged_source.is_in_state(&context, StagedState::ForCreate)?);
        Ok(())
    }

    #[test]
    fn graph_edits_retain_occurrences_and_successor_promotion_renews_them_once(
    ) -> Result<(), HolonError> {
        for ordered in [true, false] {
            let context = build_context();
            let (source_type, _) =
                staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
            let mut relationship = source_type
                .related_holons(CoreRelationshipTypeName::InstanceRelationships)?
                .read()?
                .get_by_index(0)?;
            relationship
                .with_property_value(CorePropertyTypeName::IsOrdered, ordered)?
                .with_property_value(CorePropertyTypeName::AllowsDuplicates, !ordered)?;
            let mut source =
                context.mutation().stage_new_holon(new_test_holon(&context, "source")?)?;
            source.with_descriptor(source_type.into())?;
            let first = staged_target(&context, "first")?;
            let second = if ordered { staged_target(&context, "second")? } else { first.clone() };
            source.add_related_holons("AuthoredBy", vec![first.into(), second.into()])?;
            let before = source.related_holons("AuthoredBy")?.snapshot()?;
            let original = before.occurrence_ids().unwrap();
            assert_eq!(original.len(), 2);
            force_staged_reference_for_update(&context, &source)?;
            source
                .add_related_holons("AuthoredBy", vec![staged_target(&context, "third")?.into()])?;
            assert_eq!(source.staged_state()?, StagedState::ForUpdateGraphOnly);
            let graph = source.related_holons("AuthoredBy")?.snapshot()?;
            assert_eq!(&graph.occurrence_ids().unwrap()[..2], original);
            source.with_property_value("Title", "successor")?;
            let successor = source.related_holons("AuthoredBy")?.snapshot()?;
            assert_eq!(successor.get_members(), graph.get_members());
            let ids = successor.occurrence_ids().unwrap();
            assert_eq!(ids.len(), 3);
            assert!(ids.iter().all(|id| !graph.occurrence_ids().unwrap().contains(id)));
            source.with_property_value("Title", "another edit")?;
            assert_eq!(
                source.related_holons("AuthoredBy")?.snapshot()?.occurrence_ids(),
                Some(ids)
            );
        }
        Ok(())
    }

    #[test]
    fn removal_by_staged_alias_removes_the_saved_member_and_records_its_delta(
    ) -> Result<(), HolonError> {
        use crate::core_shared_objects::pending_relationship_deltas::PendingRelationshipTarget;
        let (context, saved) = ownership_fixture(&[210], Some(true));
        let name = "RelatedTo".to_relationship_name();
        crate::descriptors::test_support::replace_saved_relationship(
            &context,
            saved.holon_id(),
            name.clone(),
            vec![saved.holon_id()],
        );
        let mut source = context.mutation().stage_new_version(saved.clone())?;
        assert_eq!(relationship_member_count(&source, "RelatedTo")?, 1);
        source.remove_related_holons("RelatedTo", vec![source.clone().into()])?;
        assert_eq!(relationship_member_count(&source, "RelatedTo")?, 0);
        let rc = source.get_holon_to_commit(&context)?;
        let guard = rc.read().unwrap();
        let Holon::Staged(staged) = &*guard else { unreachable!() };
        let delta = &staged.pending_relationship_deltas()[&name];
        assert_eq!(delta.removed.len(), 1);
        assert!(delta.removed.contains(&PendingRelationshipTarget::Saved(saved.holon_id())));
        Ok(())
    }

    #[test]
    fn identified_transient_phase_transfer_preserves_occurrences() -> Result<(), HolonError> {
        let context = build_context();
        let (source_type, _) = staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut relationship = source_type
            .related_holons(CoreRelationshipTypeName::InstanceRelationships)?
            .read()?
            .get_by_index(0)?;
        relationship.with_property_value(CorePropertyTypeName::IsOrdered, true)?;
        let mut source = new_test_holon(&context, "transient-source")?;
        source.with_descriptor(source_type.into())?;
        let target = staged_target(&context, "target")?;
        source.prepare_relationship_occurrence_identity(&"AuthoredBy".to_relationship_name())?;
        source.add_related_holons("AuthoredBy", vec![target.into()])?;
        let before = source.related_holons("AuthoredBy")?.snapshot()?;
        assert_eq!(before.occurrence_ids().unwrap().len(), 1);
        let staged = context.mutation().stage_new_holon(source)?;
        assert_eq!(
            staged.related_holons("AuthoredBy")?.snapshot()?.occurrence_ids(),
            before.occurrence_ids()
        );
        Ok(())
    }

    #[test]
    fn late_policy_initializes_ids_once_without_semantic_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let (source_type, _) = staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut relationship = source_type
            .related_holons(CoreRelationshipTypeName::InstanceRelationships)?
            .read()?
            .get_by_index(0)?;
        relationship.with_property_value(CorePropertyTypeName::IsOrdered, true)?;
        let mut source =
            context.mutation().stage_new_holon(new_test_holon(&context, "late-source")?)?;
        let target = staged_target(&context, "late-target")?;
        source.add_related_holons_ungoverned("AuthoredBy", vec![target.clone().into()])?;
        assert!(source.related_holons("AuthoredBy")?.read()?.occurrence_ids().is_none());
        source.with_descriptor(source_type.clone().into())?;
        force_staged_reference_for_update(&context, &source)?;
        source.prepare_relationship_occurrence_ids_for_commit()?;
        let first = source.related_holons("AuthoredBy")?.snapshot()?;
        assert_eq!(first.occurrence_ids().unwrap().len(), 1);
        source.prepare_relationship_occurrence_ids_for_commit()?;
        assert_eq!(
            source.related_holons("AuthoredBy")?.snapshot()?.occurrence_ids(),
            first.occurrence_ids()
        );
        assert_eq!(source.staged_state()?, StagedState::ForUpdate);
        let holon = source.get_rc_holon()?;
        let guard = holon.read().unwrap();
        let Holon::Staged(staged) = &*guard else { panic!("staged") };
        assert!(staged.pending_relationship_deltas().is_empty());
        drop(guard);

        let mut absent = staged_update_source(&context, source_type.clone())?;
        absent.add_related_holons("AuthoredBy", Vec::new())?;
        assert!(absent
            .all_related_holons()?
            .get_collection_for_relationship(&"AuthoredBy".to_relationship_name())
            .is_none());
        assert_eq!(absent.staged_state()?, StagedState::ForUpdate);

        let mut transient = new_test_holon(&context, "empty-source")?;
        transient.add_related_holons("AuthoredBy", Vec::new())?;
        transient.with_descriptor(source_type.into())?;
        let mut empty = context.mutation().stage_new_holon(transient)?;
        force_staged_reference_for_update(&context, &empty)?;
        empty.add_related_holons("AuthoredBy", Vec::new())?;
        assert_eq!(
            empty.related_holons("AuthoredBy")?.read()?.occurrence_ids(),
            Some([].as_slice())
        );
        assert_eq!(empty.staged_state()?, StagedState::ForUpdate);
        Ok(())
    }

    #[test]
    fn duplicate_disallowed_repeated_add_is_idempotent_no_op() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![target.clone().into()])?;
        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 1);
        force_staged_reference_for_update(&context, &staged_source)?;

        staged_source.add_related_holons("AuthoredBy", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 1);
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        let rc = staged_source.get_holon_to_commit(&context)?;
        let holon = rc.read().unwrap();
        let Holon::Staged(staged) = &*holon else { panic!("staged") };
        assert!(
            staged.pending_relationship_deltas().is_empty(),
            "hydration and duplicate filtering must not record an addition"
        );
        Ok(())
    }

    /// Pins the issue #516 §4.6 authority matrix for `ForCreate`: all of a new
    /// holon's relationships are staged, so the mutation-time duplicate check is
    /// authoritative there — the exact repeat is dropped without descriptor
    /// escalation and the source stays `ForCreate`.
    #[test]
    fn duplicate_disallowed_repeated_add_is_idempotent_for_described_for_create_source(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let source = new_test_holon(&context, "source-instance")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        staged_source.with_descriptor(source_descriptor.into())?;
        let target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![target.clone().into()])?;
        staged_source.add_related_holons("AuthoredBy", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 1);
        assert!(staged_source.is_in_state(&context, StagedState::ForCreate)?);
        Ok(())
    }

    /// A duplicate declared base name anywhere in the source's effective lineage is
    /// an eager local schema defect; it must surface through ordinary mutation
    /// validation rather than being swallowed or treated as a permissive fallback.
    #[test]
    fn duplicate_inherited_declaration_surfaces_through_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let source_type = new_holon_type_descriptor(&context, "source-type", "SourceType")?;
        let target_type = new_holon_type_descriptor(&context, "target-type", "TargetType")?;
        let staged_source_type = context.mutation().stage_new_holon(source_type)?;
        let staged_target_type = context.mutation().stage_new_holon(target_type)?;

        let first_declaration = new_declared_relationship_descriptor_holon(
            &context,
            "relationship-descriptor-a",
            "AuthoredBy",
            staged_source_type.clone().into(),
            staged_target_type.clone().into(),
        )?;
        let second_declaration = new_declared_relationship_descriptor_holon(
            &context,
            "relationship-descriptor-b",
            "AuthoredBy",
            staged_source_type.clone().into(),
            staged_target_type.into(),
        )?;
        let staged_first = context.mutation().stage_new_holon(first_declaration)?;
        let staged_second = context.mutation().stage_new_holon(second_declaration)?;

        let mut staged_source_type = staged_source_type;
        staged_source_type.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![staged_first.into(), staged_second.into()],
        )?;

        let mut staged_source = staged_update_source(&context, staged_source_type)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("AuthoredBy", vec![target.into()]);

        assert!(matches!(
            result,
            Err(HolonError::DuplicateInheritedDeclaration { kind, name, .. })
                if kind == "relationship" && name == "AuthoredBy"
        ));
        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 0);
        Ok(())
    }

    #[test]
    fn duplicate_disallowed_same_key_different_reference_errors() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let first_target = staged_target(&context, "author")?;
        let second_target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![first_target.into()])?;
        force_staged_reference_for_update(&context, &staged_source)?;
        let result = staged_source.add_related_holons("AuthoredBy", vec![second_target.into()]);

        assert!(matches!(
            result,
            Err(HolonError::DuplicateError(relationship, detail))
                if relationship == "AuthoredBy"
                    && detail.contains("Duplicate target key 'author'")
                    && detail.contains("non-identical references")
        ));
        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 1);
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        Ok(())
    }

    #[test]
    fn duplicate_allowed_relationship_preserves_repeated_targets() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) = staged_relationship_descriptor_with_metadata(
            &context,
            "AuthoredBy",
            Some(BaseValue::BooleanValue(true.into())),
            Some(BaseValue::BooleanValue(true.into())),
        )?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![target.clone().into()])?;
        staged_source.add_related_holons("AuthoredBy", vec![target.into()])?;

        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 2);
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdateNewVersion)?);
        let rc = staged_source.get_holon_to_commit(&context)?;
        let holon = rc.read().unwrap();
        let Holon::Staged(staged) = &*holon else { panic!("staged") };
        assert!(
            staged.pending_relationship_deltas()[&"AuthoredBy".to_relationship_name()]
                .repeated_occurrence
        );
        Ok(())
    }

    #[test]
    fn inverse_relationship_name_is_not_licensed_as_mutation_input() -> Result<(), HolonError> {
        let context = build_context();
        let fixture = relationship_pair_fixture(&context)?;
        let source = new_test_holon(&context, "person-instance")?;
        let mut staged_source = context.mutation().stage_new_holon(source)?;
        staged_source.with_descriptor((&fixture.target_type).into())?;
        let mut target = staged_target(&context, "book-instance")?;
        target.with_descriptor((&fixture.source_type).into())?;

        let result = staged_source.add_related_holons("Authors", vec![target.into()]);

        assert!(matches!(
            result,
            Err(HolonError::DescriptorDeclarationNotFound { name, .. }) if name == "Authors"
        ));
        assert_eq!(relationship_member_count(&staged_source, "Authors")?, 0);
        Ok(())
    }

    #[test]
    fn non_definitional_relationship_mutation_sets_graph_only() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![target.into()])?;

        assert!(staged_source.is_in_state(&context, StagedState::ForUpdateGraphOnly)?);
        Ok(())
    }

    #[test]
    fn definitional_relationship_mutation_sets_new_version() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(true))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        staged_source.add_related_holons("AuthoredBy", vec![target.into()])?;

        assert!(staged_source.is_in_state(&context, StagedState::ForUpdateNewVersion)?);
        Ok(())
    }

    #[test]
    fn update_cleanup_does_not_swallow_missing_descriptor() -> Result<(), HolonError> {
        let context = build_context();
        let mut source =
            context.mutation().stage_new_holon(new_test_holon(&context, "undescribed")?)?;
        let target = staged_target(&context, "target")?;
        source.add_related_holons_ungoverned("UnknownRelationship", vec![target.clone().into()])?;
        force_staged_reference_for_update(&context, &source)?;
        assert!(matches!(
            source.remove_related_holons("UnknownRelationship", vec![target.into()]),
            Err(HolonError::MissingDescribedBy { .. })
        ));
        assert_eq!(relationship_member_count(&source, "UnknownRelationship")?, 1);
        assert!(source.is_in_state(&context, StagedState::ForUpdate)?);
        Ok(())
    }

    #[test]
    fn undeclared_update_cleanup_preserves_lifecycle() -> Result<(), HolonError> {
        for definitional in [false, true] {
            let context = build_context();
            let (descriptor, _) =
                staged_relationship_descriptor(&context, "AuthoredBy", Some(definitional))?;
            let mut source = staged_update_source(&context, descriptor)?;
            let target = staged_target(&context, "author")?;
            source.add_related_holons("AuthoredBy", vec![target.clone().into()])?;
            let expected = if definitional {
                StagedState::ForUpdateNewVersion
            } else {
                StagedState::ForUpdateGraphOnly
            };
            source.add_related_holons_ungoverned(
                "UnknownRelationship",
                vec![target.clone().into()],
            )?;
            source.remove_related_holons("UnknownRelationship", vec![target.clone().into()])?;
            assert!(source.is_in_state(&context, expected)?);
            assert_eq!(relationship_member_count(&source, "UnknownRelationship")?, 0);
            assert_eq!(relationship_member_count(&source, "AuthoredBy")?, 1);
            assert!(matches!(
                source.add_related_holons("UnknownRelationship", vec![target.into()]),
                Err(HolonError::DescriptorDeclarationNotFound { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn relationship_removal_uses_definitional_classification() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;
        staged_source.add_related_holons("AuthoredBy", vec![target.clone().into()])?;
        force_staged_reference_for_update(&context, &staged_source)?;

        staged_source.remove_related_holons("AuthoredBy", vec![target.into()])?;

        assert!(staged_source.is_in_state(&context, StagedState::ForUpdateGraphOnly)?);
        let collection = staged_source.related_holons("AuthoredBy")?;
        assert!(collection.read().unwrap().get_members().is_empty());
        Ok(())
    }

    #[test]
    fn missing_relationship_descriptor_errors_before_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor(&context, "AuthoredBy", Some(false))?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("MissingRelationship", vec![target.into()]);

        assert!(matches!(
            result,
            Err(HolonError::DescriptorDeclarationNotFound { kind, name, .. })
                if kind == "relationship" && name == "MissingRelationship"
        ));
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        let collection = staged_source.related_holons("MissingRelationship")?;
        assert!(collection.read().unwrap().get_members().is_empty());
        Ok(())
    }

    #[test]
    fn missing_allows_duplicates_errors_before_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) = staged_relationship_descriptor(&context, "AuthoredBy", None)?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("AuthoredBy", vec![target.into()]);

        assert!(
            matches!(result, Err(HolonError::EmptyField(field)) if field == "AllowsDuplicates")
        );
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        let collection = staged_source.related_holons("AuthoredBy")?;
        assert!(collection.read().unwrap().get_members().is_empty());
        Ok(())
    }

    #[test]
    fn missing_is_definitional_errors_after_duplicate_policy_resolution() -> Result<(), HolonError>
    {
        let context = build_context();
        let (source_descriptor, _) = staged_relationship_descriptor_with_metadata(
            &context,
            "AuthoredBy",
            None,
            Some(BaseValue::BooleanValue(false.into())),
        )?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("AuthoredBy", vec![target.into()]);

        assert!(matches!(result, Err(HolonError::EmptyField(field)) if field == "IsDefinitional"));
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 0);
        Ok(())
    }

    #[test]
    fn invalid_allows_duplicates_errors_before_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) = staged_relationship_descriptor_with_metadata(
            &context,
            "AuthoredBy",
            Some(BaseValue::BooleanValue(false.into())),
            Some(BaseValue::StringValue(MapString("not-a-boolean".into()))),
        )?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("AuthoredBy", vec![target.into()]);

        assert!(
            matches!(result, Err(HolonError::UnexpectedValueType(_, expected)) if expected == "Boolean")
        );
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        assert_eq!(relationship_member_count(&staged_source, "AuthoredBy")?, 0);
        Ok(())
    }

    #[test]
    fn invalid_is_definitional_errors_before_mutation() -> Result<(), HolonError> {
        let context = build_context();
        let (source_descriptor, _) =
            staged_relationship_descriptor_with_invalid_is_definitional(&context, "AuthoredBy")?;
        let mut staged_source = staged_update_source(&context, source_descriptor)?;
        let target = staged_target(&context, "author")?;

        let result = staged_source.add_related_holons("AuthoredBy", vec![target.into()]);

        assert!(
            matches!(result, Err(HolonError::UnexpectedValueType(_, expected)) if expected == "Boolean")
        );
        assert!(staged_source.is_in_state(&context, StagedState::ForUpdate)?);
        let collection = staged_source.related_holons("AuthoredBy")?;
        assert!(collection.read().unwrap().get_members().is_empty());
        Ok(())
    }
}

#[cfg(test)]
fn same_collection(
    left: &crate::HolonCollectionHandle,
    right: &crate::HolonCollectionHandle,
) -> bool {
    left.storage_identity() == right.storage_identity()
}
