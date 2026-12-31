//! Assessment-scoped obligation evidence, resolved once per exact Rule or Constraint version.
use crate::{
    commitments::required_key,
    dispatch::{binding_support, BindingSupport, RuleRegistration},
    policy::{
        activation_defect, decode_activation, enforcement, obligation_policy, ActivationDefect,
        Enforcement, PreparedActivation,
    },
    ResolvedValidationBinding,
};
use core_types::HolonError;
use holons_core::{
    core_shared_objects::{read_observations::record_derivation, transactions::TransactionContext},
    DefinitionIdentity, EffectiveRelationshipMember, HolonReference, ReadableHolon,
};
use std::{
    collections::{hash_map::Entry, HashMap},
    sync::Arc,
};
use type_names::{CorePropertyTypeName, CoreValidationRuleName};

/// Everything binding consumers need to know about one exact rule version.
pub(crate) struct ResolvedRule {
    pub identity: DefinitionIdentity,
    pub key: String,
    pub enforcement: Enforcement,
    pub defect: Option<ActivationDefect>,
    /// Looked up only when enforcement is required.
    support: Option<BindingSupport>,
}

/// One effective binding with the shared resolution of its rule.
pub(crate) struct PreparedRuleBinding {
    pub binding: ResolvedValidationBinding,
    /// A rule without a readable key is an operational error for the consumer that needs it.
    rule: Result<Arc<ResolvedRule>, HolonError>,
}

impl PreparedRuleBinding {
    pub fn rule(&self) -> Result<&ResolvedRule, HolonError> {
        self.rule.as_ref().map(Arc::as_ref).map_err(Clone::clone)
    }

    /// Whether this binding requires evaluation of an implemented built-in rule. This does not
    /// establish compatibility, so it is not sufficient to prepare the evaluator's inputs.
    pub fn requires(&self, name: CoreValidationRuleName) -> bool {
        matches!(
            self.rule.as_ref().ok().and_then(|rule| rule.support),
            Some(BindingSupport::Executable(required, _)) if required == name
        )
    }

    /// The registration of a required, executable rule. Only these need placement inputs.
    pub fn executable(&self) -> Option<RuleRegistration> {
        match self.rule.as_ref().ok()?.support {
            Some(BindingSupport::Executable(_, registration)) => Some(registration),
            _ => None,
        }
    }
}

impl ResolvedRule {
    /// Implementation support for a required rule. None means the rule must not be evaluated.
    pub fn support(&self) -> Option<BindingSupport> {
        self.support
    }
}

/// Keyed by exact identity, so versions sharing a semantic key stay distinct.
#[derive(Default)]
pub(crate) struct ObligationMemo {
    activations: HashMap<DefinitionIdentity, PreparedActivation>,
    rules: HashMap<DefinitionIdentity, Result<Arc<ResolvedRule>, HolonError>>,
}

impl ObligationMemo {
    /// Reads the authored state once. A failed read aborts; an authored defect is retained.
    pub fn prepare_activation(
        &mut self,
        context: &Arc<TransactionContext>,
        reference: &HolonReference,
    ) -> Result<&PreparedActivation, HolonError> {
        let identity = DefinitionIdentity::for_reference(reference, context)?;
        Ok(match self.activations.entry(identity) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                record_derivation("obligation_activation_reads", 1);
                let value = entry
                    .key()
                    .definition_reference(context, reference)
                    .property_value(CorePropertyTypeName::ValidationActivation)?;
                entry.insert(decode_activation(value))
            }
        })
    }

    /// Supplies the prepared state without reading it.
    pub fn activation(&self, identity: &DefinitionIdentity) -> Option<&PreparedActivation> {
        self.activations.get(identity)
    }

    /// Resolves policy, activation and any required implementation of a binding's rule.
    /// Every binding of the same exact rule shares one resolution.
    pub fn resolve_binding(
        &mut self,
        context: &Arc<TransactionContext>,
        contribution: EffectiveRelationshipMember,
    ) -> Result<PreparedRuleBinding, HolonError> {
        let binding = ResolvedValidationBinding::from(contribution);
        let identity = DefinitionIdentity::for_reference(&binding.rule, context)?;
        let rule = match self.rules.get(&identity) {
            Some(rule) => rule.clone(),
            None => {
                let activation = self.prepare_activation(context, &binding.rule)?.clone();
                let rule = required_key(&binding.rule)
                    .map(|key| Arc::new(resolve_rule(identity.clone(), key, &activation)));
                self.rules.insert(identity, rule.clone());
                rule
            }
        };
        Ok(PreparedRuleBinding { binding, rule })
    }
}

fn resolve_rule(
    identity: DefinitionIdentity,
    key: String,
    activation: &PreparedActivation,
) -> ResolvedRule {
    record_derivation("rule_resolutions", 1);
    // The built-in name is recognized once for both policy and implementation.
    let name = CoreValidationRuleName::from_key(&key);
    let policy = obligation_policy(name);
    let enforcement = enforcement(policy, activation);
    let support = (enforcement == Enforcement::Required).then(|| binding_support(name));
    let defect = activation_defect(policy, activation);
    ResolvedRule { identity, key, enforcement, defect, support }
}
