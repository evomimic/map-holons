//! Host transaction orchestration for personal constitution; callers supply admission.
use crate::{ExecutionPolicy, Runtime};
use core_types::{HolonError, HolonId};
pub use holons_core::agent_spaces::PersonalName;
use holons_core::{
    agent_spaces::{current_personal_space, sovereign_agent, stage_personal_agent, SovereignAgent},
    core_shared_objects::transactions::TransactionContext,
    ReadableHolon,
};
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use std::sync::Arc;

/// Backend observations of the saved Space. An empty current collection cannot
/// certify authoritative absence across lineage history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SovereigntyObservation {
    NoAssociationObserved,
    AssociationPresent,
    Ambiguous,
}

/// Host-owned target resolved through the configured runtime, never from IPC identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstitutionTarget {
    pub space: HolonId,
    pub sovereignty: SovereigntyObservation,
}

/// Observe saved sovereign membership in a short-lived transaction, reusing adopted identity.
/// No foundation-package lookup or import participates in a status read.
pub async fn inspect_target(runtime: &Runtime) -> Result<ConstitutionTarget, HolonError> {
    let tx = runtime.session().begin_transaction().await?;
    let observed = (|| {
        let context = runtime.session().get_transaction(&tx)?;
        let space = current_personal_space(&context)?;
        let space_id = space.holon_id()?;
        let sovereignty = match sovereign_agent(&space)? {
            SovereignAgent::Unclaimed => SovereigntyObservation::NoAssociationObserved,
            SovereignAgent::Ambiguous => SovereigntyObservation::Ambiguous,
            SovereignAgent::Agent(agent) => {
                tracing::info!(space = ?space_id, person = ?agent.holon_id()?, "Reopened recorded sovereign association");
                SovereigntyObservation::AssociationPresent
            }
        };
        Ok(ConstitutionTarget { space: space_id, sovereignty })
    })();
    let archived = runtime.session().archive_transaction(&tx);
    let target = observed?;
    archived?;
    Ok(target)
}

/// Publish the Agent with its association to the existing Space.
/// The caller retains non-complete work through the existing command lifecycle.
pub async fn create_personal_agent(
    runtime: &Runtime,
    context: Arc<TransactionContext>,
    names: PersonalName,
) -> Result<MapResult, HolonError> {
    stage_personal_agent(&context, names)?;
    runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context,
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
}

/// Ordinary Commit outcome projected without runtime handles or credentials.
#[derive(Debug, PartialEq, Eq)]
pub enum ConstitutionOutcome {
    Complete,
    Rejected,
}

/// One constitution attempt per installation runtime. The conductor's existing
/// installation lease excludes a second process. This is not distributed
/// acquisition arbitration or historical sovereign-continuity enforcement.
#[derive(Default)]
pub struct PersonalConstitution {
    retained: tokio::sync::Mutex<Option<holons_core::core_shared_objects::transactions::TxId>>,
}

impl PersonalConstitution {
    pub fn available(&self) -> bool {
        self.retained.try_lock().is_ok_and(|tx| tx.is_none())
    }

    /// Complete admitted native setup without requiring profile data. This is
    /// deliberately called by startup, never by a status poll or renderer command.
    /// Returns whether this invocation established the personal association.
    pub async fn prepare_initial_space(&self, runtime: &Runtime) -> Result<bool, HolonError> {
        if !self.available() {
            return Err(HolonError::InvalidState("Constitution work requires remediation".into()));
        }
        match inspect_target(runtime).await?.sovereignty {
            SovereigntyObservation::AssociationPresent => return Ok(false),
            SovereigntyObservation::Ambiguous => {
                return Err(HolonError::InvalidState(
                    "The sovereign association is ambiguous; existing state has been retained"
                        .into(),
                ))
            }
            SovereigntyObservation::NoAssociationObserved => {}
        }
        if self.submit(runtime, PersonalName::default()).await? != ConstitutionOutcome::Complete {
            return Err(HolonError::InvalidState(
                "Constitution was rejected; transaction retained for remediation".into(),
            ));
        }
        Ok(true)
    }

    /// Keep non-complete work in the RuntimeSession for existing remediation;
    /// repeated Welcome requests cannot restage a second candidate.
    pub async fn submit(
        &self,
        runtime: &Runtime,
        names: PersonalName,
    ) -> Result<ConstitutionOutcome, HolonError> {
        let mut retained = self.retained.try_lock().map_err(|_| {
            HolonError::InvalidState("Personal constitution is already in progress".into())
        })?;
        if retained.is_some() {
            return Err(HolonError::InvalidState(
                "The existing constitution transaction requires remediation/resubmission; no second Agent will be created".into(),
            ));
        }
        let target = inspect_target(runtime).await?;
        if target.sovereignty != SovereigntyObservation::NoAssociationObserved {
            return Err(HolonError::InvalidState(
                "This space already has a sovereign association or cannot be resolved".into(),
            ));
        }
        let tx = runtime.session().begin_transaction().await?;
        *retained = Some(tx);
        let context = runtime.session().get_transaction(&tx)?;
        let result = create_personal_agent(runtime, context.clone(), names).await;
        let outcome = match result {
            Ok(MapResult::Reference(response)) => match response
                .property_value(type_names::CorePropertyTypeName::CommitRequestStatus)?
            {
                Some(base_types::BaseValue::StringValue(status)) if status.0 == "Complete" => {
                    ConstitutionOutcome::Complete
                }
                Some(base_types::BaseValue::StringValue(status)) if status.0 == "Rejected" => {
                    ConstitutionOutcome::Rejected
                }
                _ => return Err(HolonError::InvalidState(
                    "Commit did not return a recognized completion outcome; transaction retained"
                        .into(),
                )),
            },
            Ok(_) => {
                return Err(HolonError::InvalidState(
                    "Commit response unavailable; transaction retained".into(),
                ))
            }
            // An execution error may follow persistence. Retain the original
            // transaction rather than infer safe recreation from pool contents.
            Err(error) => return Err(error),
        };
        if outcome == ConstitutionOutcome::Complete {
            // Keep the original transaction fenced until saved membership is
            // readable; Complete alone must not permit a second candidate.
            if inspect_target(runtime).await?.sovereignty
                != SovereigntyObservation::AssociationPresent
            {
                return Err(HolonError::InvalidState(
                    "The saved sovereign association could not be verified; transaction retained"
                        .into(),
                ));
            }
            runtime.session().archive_transaction(&tx)?;
            *retained = None;
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn native_setup_does_not_attempt_to_replace_retained_work() {
        let manager = holons_client::init_client_runtime(None);
        let runtime = Runtime::new(Arc::new(crate::RuntimeSession::new(manager, None)));
        let constitution = PersonalConstitution::default();
        // An in-flight attempt is excluded before any target observation or staging.
        let in_progress = constitution.retained.lock().await;
        assert!(matches!(constitution.prepare_initial_space(&runtime).await,
            Err(HolonError::InvalidState(message)) if message.contains("remediation")));
        assert!(matches!(constitution.submit(&runtime, PersonalName::default()).await,
            Err(HolonError::InvalidState(message)) if message.contains("already in progress")));
        drop(in_progress);
        let tx = runtime.session().begin_transaction().await.unwrap();
        *constitution.retained.lock().await = Some(tx);
        assert!(!constitution.available());
        let result = constitution.prepare_initial_space(&runtime).await;
        assert!(
            matches!(result, Err(HolonError::InvalidState(message)) if message.contains("remediation"))
        );
        assert_eq!(*constitution.retained.lock().await, Some(tx));
        assert!(runtime.session().get_transaction(&tx).is_ok());
        runtime.session().archive_transaction(&tx).unwrap();
    }

    #[tokio::test]
    async fn status_requires_adoption_without_attempting_guest_discovery() {
        let manager = holons_client::init_client_runtime(None);
        let runtime = Runtime::new(std::sync::Arc::new(crate::RuntimeSession::new(manager, None)));
        let result = inspect_target(&runtime).await;
        assert!(
            matches!(result, Err(HolonError::InvalidState(message)) if message.contains("not adopted"))
        );
    }
}
