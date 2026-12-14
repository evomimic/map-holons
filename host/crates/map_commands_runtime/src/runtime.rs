use std::sync::Arc;

use core_types::HolonError;

use holons_core::core_shared_objects::transactions::TransactionLifecycleState;

use map_commands_contract::{MapCommand, MapResult, MutationClassification, TransactionAction};

use super::runtime_session::RuntimeSession;
use super::{holon_command_handler, space_handler, transaction_handler};

/// The MAP Commands execution boundary.
///
/// All MAP command execution flows through `Runtime::execute_command`. It
/// enforces lifecycle policy via `CommandLifecyclePolicy` and routes to
/// scope-specific handlers.
///
/// Wire binding (IPC envelope → domain command) is handled by the caller
/// (Conductora) before reaching this layer.
#[derive(Debug, Clone)]
pub struct Runtime {
    session: Arc<RuntimeSession>,
}

#[derive(Debug, Clone, Default)]
pub struct ExecutionPolicy {
    pub snapshot_after: bool,
    pub disable_undo: bool,
    pub marker_id: Option<String>,
    pub label: Option<String>,
}

impl Runtime {
    pub fn new(session: Arc<RuntimeSession>) -> Self {
        Self { session }
    }

    /// Returns a reference to the session for transaction lookups during binding.
    pub fn session(&self) -> &Arc<RuntimeSession> {
        &self.session
    }

    /// Enforce lifecycle policy and route a bound domain command to its handler.
    pub async fn execute_command(
        &self,
        command: MapCommand,
        policy: ExecutionPolicy,
    ) -> Result<MapResult, HolonError> {
        let lifecycle_policy = command.policy();
        let command_label = command.label();

        let is_commit = match &command {
            MapCommand::Transaction(cmd) => matches!(cmd.action, TransactionAction::Commit),
            _ => false,
        };
        // Extract context for lifecycle checks (Transaction and Holon commands have one)
        let context = match &command {
            MapCommand::Transaction(cmd) => Some(Arc::clone(&cmd.context)),
            MapCommand::Holon(cmd) => Some(Arc::clone(&cmd.context)),
            MapCommand::Space(_) => None,
        };

        if context.as_ref().is_some_and(|context| context.is_restricted_cache_read())
            && !matches!(&command, MapCommand::Holon(command) if matches!(&command.action, map_commands_contract::HolonAction::Read(_))
                && lifecycle_policy.mutation == MutationClassification::ReadOnly)
        {
            return Err(HolonError::InvalidParameter(
                "Session-derived ingress supports only Holon reads".into(),
            ));
        }

        let disposing = matches!(&command, MapCommand::Transaction(cmd) if matches!(cmd.action, TransactionAction::Dispose));
        let rewinds_state = matches!(&command, MapCommand::Transaction(cmd) if matches!(cmd.action,
            TransactionAction::UndoLast | TransactionAction::RedoLast | TransactionAction::UndoToMarker { .. } | TransactionAction::RedoToMarker { .. }));
        let mutating =
            rewinds_state || lifecycle_policy.mutation != MutationClassification::ReadOnly;

        // Unknown transactions retain the same read surface and refuse every mutating command.
        if let Some(ctx) = &context {
            let state = ctx.lifecycle_state();
            if (state == TransactionLifecycleState::OutcomeUnknown && mutating)
                || (lifecycle_policy.requires_open_tx
                    && !matches!(
                        state,
                        TransactionLifecycleState::Open | TransactionLifecycleState::OutcomeUnknown
                    ))
            {
                let tx_id = ctx.tx_id().value();
                return match state {
                    TransactionLifecycleState::Committed => {
                        Err(HolonError::TransactionAlreadyCommitted { tx_id })
                    }
                    state => {
                        Err(HolonError::TransactionNotOpen { tx_id, state: format!("{state:?}") })
                    }
                };
            }
        }

        // A lease covers execution and recovery persistence, and excludes disposal.
        let _lease = if disposing {
            None
        } else if let Some(ctx) = &context {
            let admission = self.session.admission(ctx.tx_id())?;
            let is_load = match &command {
                MapCommand::Transaction(cmd) => match &cmd.action {
                    TransactionAction::DanceV2 { invocation } => {
                        invocation.dance_name()?.to_string() == "LoadHolons"
                    }
                    _ => false,
                },
                _ => false,
            };
            Some(if is_load { admission.enter_load()? } else { admission.enter(mutating)? })
        } else {
            None
        };

        // Commit guard: hold across handler execution for commit-guarded commands
        let _commit_guard = if lifecycle_policy.requires_commit_guard {
            if let Some(ref ctx) = context {
                Some(ctx.begin_host_commit_ingress_guard()?)
            } else {
                None
            }
        } else {
            None
        };

        // Mutation entry check: for non-commit-guarded mutating commands
        if !lifecycle_policy.requires_commit_guard
            && lifecycle_policy.mutation == MutationClassification::Mutating
        {
            if let Some(ref ctx) = context {
                ctx.ensure_host_mutation_entry_allowed()?;
            }
        }

        // Saved inputs authorize retained bindings. Invocation/transient construction
        // does not alter those inputs; persistent edits and unknown dances may.
        let binding_change = match &command {
            MapCommand::Holon(cmd) => {
                matches!(&cmd.action, map_commands_contract::HolonAction::Write(_))
                    && !matches!(cmd.target, holons_core::HolonReference::Transient(_))
            }
            MapCommand::Transaction(cmd) => match &cmd.action {
                TransactionAction::NewHolon { .. } => false,
                TransactionAction::UndoLast
                | TransactionAction::RedoLast
                | TransactionAction::UndoToMarker { .. }
                | TransactionAction::RedoToMarker { .. } => true,
                TransactionAction::DanceV2 { invocation } => {
                    // These kernel contracts construct presentation/query artifacts;
                    // they do not edit the saved semantic selection graph.
                    let name = invocation.dance_name()?.to_string();
                    name != type_names::ThemeTypeName::LoadTheme.name().to_string()
                        && !matches!(
                            name.as_str(),
                            "MaterializeVisualizer"
                                | "QueryDance"
                                | "ResolveVisualizerUsage"
                                | "ResolveComposition"
                        )
                }
                _ => lifecycle_policy.mutation != MutationClassification::ReadOnly,
            },
            MapCommand::Space(_) => false,
        };
        let _binding_change = if binding_change {
            Some(self.session.usage_transactions.begin_binding_change()?)
        } else {
            None
        };

        let tx_id_for_snapshot = context.as_ref().map(|ctx| ctx.tx_id());
        let profile = std::env::var_os("MAP_PROFILE").is_some();
        let route_started = std::time::Instant::now();
        let routed = self.route_command(command).await;
        let route_ms = route_started.elapsed().as_secs_f64() * 1000.0;
        let snapshot_started = std::time::Instant::now();
        if profile && routed.is_err() {
            eprintln!(
                "[MAP-PROFILE] command={} route_ms={:.3} outcome=error",
                command_label, route_ms
            );
        }
        let result = routed?;

        // Persist after every mutable non-commit command so the store can clear
        // the redo stack unconditionally. EU creation only happens when
        // snapshot_after=true; crash-recovery state is always written.
        if lifecycle_policy.mutation != MutationClassification::ReadOnly && !is_commit {
            if let Some(tx_id) = tx_id_for_snapshot {
                self.session.persist_success(&tx_id, command_label, policy).await?;
            }
        }

        if profile {
            eprintln!(
                "[MAP-PROFILE] command={} route_ms={:.3} recovery_ms={:.3}",
                command_label,
                route_ms,
                snapshot_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(result)
    }

    /// Routes a bound domain command to its scope-specific handler.
    async fn route_command(&self, command: MapCommand) -> Result<MapResult, HolonError> {
        match command {
            MapCommand::Space(cmd) => space_handler::handle_space(&self.session, cmd).await,
            MapCommand::Transaction(cmd) => {
                transaction_handler::handle_transaction(&self.session, cmd).await
            }
            MapCommand::Holon(cmd) => holon_command_handler::handle_holon_command(cmd).await,
        }
    }
}
