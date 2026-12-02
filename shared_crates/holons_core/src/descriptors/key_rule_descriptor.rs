use crate::descriptors::{
    accessor_helpers, equals_or_extends, resolve_core_descriptor_for, Descriptor, TypeHeader,
};
use crate::reference_layer::HolonReference;
use core_types::HolonError;

/// Executable Core key-rule families, recognized by descriptor identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeyRuleStrategy {
    None,
    TypeName,
    SchemaName,
    EnumVariant,
    Relationship,
    ExtendedType,
    DescribedType,
    ConstraintInstance,
    Format,
    RelationshipPair,
}

impl KeyRuleStrategy {
    /// Whether this strategy explicitly suppresses semantic keys.
    pub fn is_keyless(self) -> bool {
        self == Self::None
    }

    fn candidates() -> [(type_names::CoreHolonTypeName, Self); 10] {
        use type_names::CoreHolonTypeName as N;
        use KeyRuleStrategy as S;
        [
            (N::NoneRule, S::None),
            (N::TypeNameRule, S::TypeName),
            (N::SchemaNameRule, S::SchemaName),
            (N::EnumVariantRule, S::EnumVariant),
            (N::RelationshipRule, S::Relationship),
            (N::ExtendedTypeRule, S::ExtendedType),
            (N::DescribedTypeRule, S::DescribedType),
            (N::ConstraintInstanceRule, S::ConstraintInstance),
            (N::FormatRule, S::Format),
            (N::RelationshipPairRule, S::RelationshipPair),
        ]
    }
}

/// Readable selection defects, independent of operational graph failures.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeyRuleSelectionDefect {
    MissingSelection,
    MultipleSelections { count: usize },
    StrategyDescriptorSelected,
    AbstractStrategy,
    UnsupportedStrategy,
    NotAKeyRule,
}

/// Separates invalid selections from failures to read their graph.
#[derive(Debug)]
pub enum KeyRuleResolutionError {
    Selection(KeyRuleSelectionDefect),
    Read(HolonError),
}
impl From<HolonError> for KeyRuleResolutionError {
    fn from(error: HolonError) -> Self {
        Self::Read(error)
    }
}
impl From<KeyRuleSelectionDefect> for KeyRuleResolutionError {
    fn from(defect: KeyRuleSelectionDefect) -> Self {
        Self::Selection(defect)
    }
}
impl KeyRuleResolutionError {
    /// Converts a descriptor diagnostic at a command or ordinary read boundary.
    pub fn into_holon_error(self, descriptor_label: impl FnOnce() -> String) -> HolonError {
        match self {
            Self::Read(error) => error,
            Self::Selection(KeyRuleSelectionDefect::MissingSelection) => {
                HolonError::NoEffectiveKeyRule { descriptor: descriptor_label() }
            }
            Self::Selection(defect) => HolonError::WrongDescriptorKind {
                expected: "a supported concrete key-rule instance".into(),
                found: format!("{defect:?}"),
                descriptor: descriptor_label(),
            },
        }
    }

    pub(crate) fn for_descriptor(self, descriptor: &HolonReference) -> HolonError {
        self.into_holon_error(|| accessor_helpers::descriptor_label(descriptor))
    }
}

/// Retains the selected instance as well as the nearest recognized Core strategy.
#[derive(Clone, Debug)]
pub struct ResolvedKeyRule {
    /// Exact selected instance, retaining configuration.
    pub instance: HolonReference,
    /// Executable built-in family.
    pub strategy: KeyRuleStrategy,
    /// Nearest recognized Core descriptor in the describing type lineage.
    pub strategy_descriptor: HolonReference,
}

enum StrategyResolution {
    Classified(KeyRuleStrategy),
    Resolved(ResolvedKeyRule),
}

impl StrategyResolution {
    fn strategy(&self) -> KeyRuleStrategy {
        match self {
            Self::Classified(strategy) => *strategy,
            Self::Resolved(rule) => rule.strategy,
        }
    }
}

/// Runtime wrapper for a selected key-rule instance and its configuration.
pub struct KeyRuleDescriptor {
    holon: HolonReference,
    resolved_strategy: Option<StrategyResolution>,
}
impl KeyRuleDescriptor {
    /// Wraps a selection without resolving or replacing it.
    pub fn from_holon(holon: HolonReference) -> Self {
        Self { holon, resolved_strategy: None }
    }

    pub(crate) fn with_prepared_strategy(mut self, strategy: KeyRuleStrategy) -> Self {
        self.resolved_strategy = Some(StrategyResolution::Classified(strategy));
        self
    }

    /// Header of the selected instance.
    pub fn header(&self) -> TypeHeader<'_> {
        TypeHeader::new(&self.holon)
    }

    /// Reuses the strategy from selection or prepared metadata when available.
    pub fn is_keyless(&self) -> Result<bool, HolonError> {
        if let Some(resolution) = &self.resolved_strategy {
            return Ok(resolution.strategy().is_keyless());
        }
        Ok(self.resolve().map_err(|error| error.for_descriptor(&self.holon))?.strategy.is_keyless())
    }

    /// Whether the selection resolves to a supported concrete key-rule instance.
    pub fn is_key_rule(&self) -> Result<bool, HolonError> {
        if self.resolved_strategy.is_some() {
            return Ok(true);
        }
        match self.resolve() {
            Ok(_) => Ok(true),
            Err(KeyRuleResolutionError::Selection(_)) => Ok(false),
            Err(KeyRuleResolutionError::Read(error)) => Err(error),
        }
    }

    /// Resolves one effective selection. Reacquire it after editing its strategy graph.
    pub fn select(members: &[HolonReference]) -> Result<Self, KeyRuleResolutionError> {
        let rule = Self::resolve_selection(members)?;
        Ok(Self {
            holon: rule.instance.clone(),
            resolved_strategy: Some(StrategyResolution::Resolved(rule)),
        })
    }

    /// Prepares the strategy family while retaining readable selection defects.
    pub fn classify(
        members: &[HolonReference],
    ) -> Result<Result<KeyRuleStrategy, KeyRuleSelectionDefect>, HolonError> {
        match Self::resolve_selection(members) {
            Ok(rule) => Ok(Ok(rule.strategy)),
            Err(KeyRuleResolutionError::Selection(defect)) => Ok(Err(defect)),
            Err(KeyRuleResolutionError::Read(error)) => Err(error),
        }
    }

    fn resolve_selection(
        members: &[HolonReference],
    ) -> Result<ResolvedKeyRule, KeyRuleResolutionError> {
        let member = match members {
            [] => return Err(KeyRuleSelectionDefect::MissingSelection.into()),
            [member] => member,
            many => {
                return Err(KeyRuleSelectionDefect::MultipleSelections { count: many.len() }.into())
            }
        };
        Self::from_holon(member.clone()).resolve()
    }

    /// Resolves only instances; descriptor names merely narrow identity comparisons.
    pub fn resolve(&self) -> Result<ResolvedKeyRule, KeyRuleResolutionError> {
        self.resolve_with_observer(&mut |_, _| {})
    }

    /// Reports the describing selection and traversed strategy lineage for preparation demand.
    pub fn resolve_with_observer(
        &self,
        observe: &mut impl FnMut(type_names::CoreRelationshipTypeName, usize),
    ) -> Result<ResolvedKeyRule, KeyRuleResolutionError> {
        use type_names::{CoreHolonTypeName as N, CoreRelationshipTypeName as R};
        use KeyRuleSelectionDefect as D;
        if let Some(StrategyResolution::Resolved(rule)) = &self.resolved_strategy {
            return Ok(rule.clone());
        }
        let root = resolve_core_descriptor_for(
            &self.holon,
            &N::KeyRuleType.descriptor_key(&N::HolonType).0,
        )?;
        if equals_or_extends(&self.holon, &root)? {
            return Err(D::StrategyDescriptorSelected.into());
        }
        let strategy = super::inheritance::described_by_descriptor(&self.holon)?;
        observe(R::DescribedBy, usize::from(strategy.is_some()));
        let Some(strategy) = strategy else { return Err(D::NotAKeyRule.into()) };
        let mut lineage = Vec::new();
        for (index, ancestor) in super::walk_extends_chain(&strategy).enumerate() {
            let ancestor = ancestor?;
            if index != 0 {
                observe(R::Extends, 1);
            }
            let reached_root = super::same_definition(&ancestor, &root)?;
            lineage.push(ancestor);
            if reached_root {
                break;
            }
        }
        if !super::same_definition(lineage.last().unwrap_or(&strategy), &root)? {
            return Err(D::NotAKeyRule.into());
        }
        if TypeHeader::new(&strategy).is_abstract_type()? {
            return Err(D::AbstractStrategy.into());
        }
        for ancestor in lineage {
            let name = TypeHeader::new(&ancestor).type_name()?;
            for (candidate, family) in KeyRuleStrategy::candidates() {
                if name != candidate.as_holon_name() {
                    continue;
                }
                let canonical = resolve_core_descriptor_for(
                    &self.holon,
                    &candidate.descriptor_key(&N::KeyRuleType).0,
                )?;
                if super::same_definition(&ancestor, &canonical)? {
                    return Ok(ResolvedKeyRule {
                        instance: self.holon.clone(),
                        strategy: family,
                        strategy_descriptor: ancestor,
                    });
                }
            }
        }
        Err(D::UnsupportedStrategy.into())
    }
}

impl From<HolonReference> for KeyRuleDescriptor {
    fn from(holon: HolonReference) -> Self {
        Self::from_holon(holon)
    }
}

impl Descriptor for KeyRuleDescriptor {
    fn holon(&self) -> &HolonReference {
        &self.holon
    }
}

#[cfg(test)]
const _: fn() = || {
    // Compile-time guard: this wrapper must continue implementing Descriptor.
    fn assert_impl<T: Descriptor>() {}
    assert_impl::<KeyRuleDescriptor>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_shared_objects::transactions::TransactionContext;
    use crate::descriptors::resolve_core_descriptor;
    use crate::descriptors::test_support::{
        build_context, build_key_rule_context, new_descriptor_holon,
    };
    use crate::reference_layer::WritableHolon;
    use type_names::CoreRelationshipTypeName;

    fn instance(
        context: &std::sync::Arc<TransactionContext>,
        key: &str,
        strategy: HolonReference,
    ) -> Result<HolonReference, HolonError> {
        let mut instance = new_descriptor_holon(context, key, "Configured", "Holon")?;
        instance.with_descriptor(strategy)?;
        Ok(instance.into())
    }

    #[test]
    fn resolves_instances_and_preserves_identity() -> Result<(), HolonError> {
        let context = build_key_rule_context()?;
        for (name, expected) in KeyRuleStrategy::candidates() {
            let key = format!("Canonical.{}", name.as_holon_name());
            let selected = resolve_core_descriptor(&context, &key)?;
            let rule = KeyRuleDescriptor::select(&[selected.clone()])
                .map_err(|error| error.for_descriptor(&selected))?;
            let reads = super::super::inheritance::lineage_edge_reads(&selected);
            let resolved = rule.resolve().map_err(|error| error.for_descriptor(&selected))?;
            assert_eq!(resolved.instance, selected);
            assert_eq!(resolved.strategy, expected);
            assert_eq!(rule.is_keyless()?, expected == KeyRuleStrategy::None);
            assert_eq!(super::super::inheritance::lineage_edge_reads(&selected), reads);
            let mut keyless_instance = context.mutation().new_holon(None)?;
            keyless_instance.with_descriptor(resolved.strategy_descriptor)?;
            assert_eq!(
                KeyRuleDescriptor::from_holon(keyless_instance.into()).is_keyless()?,
                expected.is_keyless()
            );
        }
        Ok(())
    }

    #[test]
    fn resolves_nearest_core_strategy_through_custom_lineage() -> Result<(), HolonError> {
        let context = build_key_rule_context()?;
        let base = resolve_core_descriptor(&context, "NoneRule.KeyRuleType")?;
        let mut custom = new_descriptor_holon(&context, "custom", "Custom", "Holon")?;
        custom.add_related_holons(CoreRelationshipTypeName::Extends, vec![base.clone()])?;
        let selected = instance(&context, "configured", custom.into())?;
        let resolved = KeyRuleDescriptor::from_holon(selected.clone())
            .resolve()
            .map_err(|error| error.for_descriptor(&selected))?;
        assert_eq!(resolved.instance, selected);
        assert_eq!(resolved.strategy_descriptor, base);
        assert_eq!(resolved.strategy, KeyRuleStrategy::None);
        Ok(())
    }

    #[test]
    fn nearest_recognized_descriptor_wins() -> Result<(), HolonError> {
        let context = build_key_rule_context()?;
        let none = resolve_core_descriptor(&context, "NoneRule.KeyRuleType")?;
        let mut nearer = resolve_core_descriptor(&context, "TypeNameRule.KeyRuleType")?;
        nearer.remove_related_holons(
            CoreRelationshipTypeName::Extends,
            vec![resolve_core_descriptor(&context, "KeyRuleType.HolonType")?],
        )?;
        nearer.add_related_holons(CoreRelationshipTypeName::Extends, vec![none])?;
        let selected = resolve_core_descriptor(&context, "Canonical.TypeNameRule")?;
        let resolved = KeyRuleDescriptor::from_holon(selected.clone())
            .resolve()
            .map_err(|error| error.for_descriptor(&selected))?;
        assert_eq!(resolved.strategy, KeyRuleStrategy::TypeName);
        assert_eq!(resolved.strategy_descriptor, nearer);
        Ok(())
    }

    #[test]
    fn graph_failures_remain_read_errors() -> Result<(), HolonError> {
        let context = build_key_rule_context()?;
        let strategy = resolve_core_descriptor(&context, "NoneRule.KeyRuleType")?;
        let mut selected = instance(&context, "ambiguous-describer", strategy)?;
        selected.add_related_holons(
            CoreRelationshipTypeName::DescribedBy,
            vec![resolve_core_descriptor(&context, "FormatRule.KeyRuleType")?],
        )?;
        assert!(matches!(
            KeyRuleDescriptor::from_holon(selected).resolve(),
            Err(KeyRuleResolutionError::Read(HolonError::MultipleDescribedBy { count: 2, .. }))
        ));
        let missing_scope = build_context();
        let selected = new_descriptor_holon(&missing_scope, "unreadable-scope", "Other", "Holon")?;
        assert!(matches!(
            KeyRuleDescriptor::from_holon(selected.into()).resolve(),
            Err(KeyRuleResolutionError::Read(_))
        ));
        Ok(())
    }

    #[test]
    fn reports_typed_selection_defects() -> Result<(), HolonError> {
        use KeyRuleSelectionDefect as D;
        let context = build_key_rule_context()?;
        let root = resolve_core_descriptor(&context, "KeyRuleType.HolonType")?;
        let canonical = resolve_core_descriptor(&context, "Canonical.NoneRule")?;
        let strategy = resolve_core_descriptor(&context, "NoneRule.KeyRuleType")?;
        let mut unsupported = new_descriptor_holon(&context, "unsupported", "Custom", "Holon")?;
        unsupported.add_related_holons(CoreRelationshipTypeName::Extends, vec![root.clone()])?;
        let mut impostor = new_descriptor_holon(&context, "impostor", "NoneRule", "Holon")?;
        impostor.add_related_holons(CoreRelationshipTypeName::Extends, vec![root.clone()])?;
        let unrelated = new_descriptor_holon(&context, "unrelated", "Other", "Holon")?;
        let cases = vec![
            (vec![], D::MissingSelection),
            (vec![canonical.clone(), canonical], D::MultipleSelections { count: 2 }),
            (vec![strategy], D::StrategyDescriptorSelected),
            (vec![instance(&context, "abstract-instance", root)?], D::AbstractStrategy),
            (
                vec![instance(&context, "unsupported-instance", unsupported.into())?],
                D::UnsupportedStrategy,
            ),
            (
                vec![instance(&context, "impostor-instance", impostor.into())?],
                D::UnsupportedStrategy,
            ),
            (vec![instance(&context, "wrong-instance", unrelated.into())?], D::NotAKeyRule),
            (
                vec![new_descriptor_holon(&context, "no-describer", "Other", "Holon")?.into()],
                D::NotAKeyRule,
            ),
        ];
        for (members, expected) in cases {
            assert!(
                matches!(KeyRuleDescriptor::select(&members), Err(KeyRuleResolutionError::Selection(actual)) if actual == expected)
            );
        }
        Ok(())
    }
}
