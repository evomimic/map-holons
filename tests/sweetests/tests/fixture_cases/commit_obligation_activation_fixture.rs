//! Persistent activation through public Commit: exact-version adoption and declaration validity.
use super::described_instance_helpers::saved;
use super::enum_default_helpers::*;
use super::schema_authoring_helpers::{replace_target, stage_definition};
use core_types::CommitValidationViolationKind;
use holons_prelude::prelude::*;
use holons_test::*;

const ACTIVATION: &str = "ValidationActivation";

fn code(value: &str) -> PropertyMap {
    [("Code".to_property_name(), value.to_base_value())].into()
}

/// Stages a rule or constraint owned by the shared test Schema.
fn obligation(
    init: &mut TestCaseInit,
    key: &str,
    family: &str,
    properties: PropertyMap,
) -> Result<TestReference, HolonError> {
    let TestCaseInit { test_case, fixture_context, fixture_holons, .. } = init;
    let owner = saved(fixture_context, test_case, fixture_holons, "BookAuthorInverseSchema")?;
    let family = saved(fixture_context, test_case, fixture_holons, family)?;
    stage_definition(
        fixture_context,
        test_case,
        fixture_holons,
        key,
        properties,
        &[("RuleOf", &owner), ("DescribedBy", &family)],
    )
}

/// An extension rule for which no implementation is registered.
fn extension_rule(
    init: &mut TestCaseInit,
    key: &str,
    activation: Option<&str>,
) -> Result<TestReference, HolonError> {
    let mut properties: PropertyMap = [
        ("DeterminismClass".to_property_name(), token("Deterministic")),
        ("SemanticAuthority".to_property_name(), "ActivationFixture".to_base_value()),
        ("ValidationLevel".to_property_name(), token("Holon")),
        (
            "ValidationRuleDescription".to_property_name(),
            "Extension rule without an implementation".to_base_value(),
        ),
    ]
    .into();
    if let Some(activation) = activation {
        properties.insert(ACTIVATION.to_property_name(), token(activation));
    }
    obligation(init, key, "HolonValidationRule.HolonType", properties)
}

fn new_version(
    init: &mut TestCaseInit,
    source: &TestReference,
) -> Result<TestReference, HolonError> {
    init.test_case.add_stage_new_version_step(
        &mut init.fixture_holons,
        source.clone(),
        None,
        MapInteger(1),
        None,
        None,
    )
}

fn edit(
    init: &mut TestCaseInit,
    subject: TestReference,
    property: &str,
    value: BaseValue,
) -> Result<TestReference, HolonError> {
    set(&mut init.test_case, &mut init.fixture_holons, subject, property, value)
}

/// Stages a successor that replaces one exact target.
fn relinked_version(
    init: &mut TestCaseInit,
    source: &TestReference,
    relationship: &str,
    old: &TestReference,
    new: &TestReference,
) -> Result<TestReference, HolonError> {
    let version = new_version(init, source)?;
    replace_target(&mut init.test_case, &mut init.fixture_holons, version, relationship, old, new)
}

fn commit_roots(init: &mut TestCaseInit) -> Result<(), HolonError> {
    init.test_case.add_commit_step(
        &mut init.fixture_holons,
        ExpectedCommitStatus::Complete,
        None,
        None,
    )
}

fn commit_versions(
    init: &mut TestCaseInit,
    versions: Vec<TestReference>,
) -> Result<(), HolonError> {
    let candidates = versions
        .into_iter()
        .map(|token| ExpectedCommitCandidate::new(token, ExpectedDisposition::NewVersion))
        .collect();
    init.test_case.add_commit_step_with_dispositions(
        &mut init.fixture_holons,
        ExpectedCommitStatus::Complete,
        candidates,
        None,
        None,
    )
}

/// Commits another version of an established holon in its own transaction, once the Enabled
/// successors are saved. Governance by the latest saved activation would now be visible.
fn commit_later_successor(
    init: &mut TestCaseInit,
    established: &TestReference,
    value: &str,
) -> Result<(), HolonError> {
    init.test_case.add_begin_transaction_step(None, None)?;
    let version = new_version(init, established)?;
    let version = edit(init, version, "Code", value.to_base_value())?;
    commit_versions(init, vec![version])
}

/// Rejects a workset of new roots, checking that none of them was persisted.
fn reject_new_root(
    init: &mut TestCaseInit,
    subject: &TestReference,
    finding: ExpectedValidationFinding,
) -> Result<(), HolonError> {
    init.test_case.add_commit_step_with_rejection_checks(&init.fixture_holons, vec![], None)?;
    init.test_case.add_verify_commit_rejection_step(
        vec![ExpectedRejectedHolon {
            token: subject.clone(),
            validation_state: holons_core::core_shared_objects::holon::ValidationState::Invalid,
            findings: vec![finding],
        }],
        MapInteger(1),
        None,
    )
}

/// Enabling a constraint publishes a version. Holons under the original type, including their
/// successors, keep the Disabled version they reach. Only the adopting type enforces it.
pub fn commit_constraint_activation_continuity_fixture() -> Result<DancesTestCase, HolonError> {
    let mut init = start("Constraint activation version continuity")?;
    let family = "StringLengthConstraint.ConstraintType";
    let constraint = obligation(
        &mut init,
        "ActivationContinuity.StringLengthConstraint",
        family,
        [
            ("ConstraintName".to_property_name(), "ActivationContinuity".to_base_value()),
            ("Maximum".to_property_name(), 3_i64.to_base_value()),
            ("MaximumIsInclusive".to_property_name(), true.to_base_value()),
            (ACTIVATION.to_property_name(), token("Disabled")),
        ]
        .into(),
    )?;
    let value_type = definition(
        &mut init,
        "ActivationContinuity.MapStringValueType",
        "ActivationContinuityString",
        "MetaStringValueType.MetaValueType",
        "MapStringValueType.StringValueType",
        PropertyMap::new(),
    )?;
    let value_type = relate(
        &mut init.test_case,
        &mut init.fixture_holons,
        value_type,
        "Constraints",
        constraint.clone(),
    )?;
    let code_property =
        property(&mut init, "ActivationContinuity.Code", "Code", value_type.clone(), false, None)?;
    let record = record_type(&mut init, "ActivationContinuity.Record", code_property.clone())?;
    let original = instance(&mut init, "ActivationContinuity.Original", &record, code("overlong"))?;
    commit_roots(&mut init)?;

    init.test_case.add_begin_transaction_step(None, None)?;
    let enabled = new_version(&mut init, &constraint)?;
    let enabled = edit(&mut init, enabled, ACTIVATION, token("Enabled"))?;
    let enforcing_type =
        relinked_version(&mut init, &value_type, "Constraints", &constraint, &enabled)?;
    let enforcing_property =
        relinked_version(&mut init, &code_property, "ValueType", &value_type, &enforcing_type)?;
    let enforcing_record = relinked_version(
        &mut init,
        &record,
        "InstanceProperties",
        &code_property,
        &enforcing_property,
    )?;
    // The holon's own successor is still governed by the original type.
    let successor = new_version(&mut init, &original)?;
    let successor = edit(&mut init, successor, "Code", "also overlong".to_base_value())?;
    commit_versions(
        &mut init,
        vec![
            enabled.clone(),
            enforcing_type.clone(),
            enforcing_property,
            enforcing_record.clone(),
            successor.clone(),
        ],
    )?;
    commit_later_successor(&mut init, &successor, "overlong after publication")?;

    init.test_case.add_begin_transaction_step(None, None)?;
    let constraint_type =
        saved(&init.fixture_context, &mut init.test_case, &mut init.fixture_holons, family)?;
    let adopting = instance(
        &mut init,
        "ActivationContinuity.Adopting",
        &enforcing_record,
        code("also overlong"),
    )?;
    // Finding expectations use tokens as given, so name the saved versions rather than the
    // staged ones that published them.
    let enabled = init.fixture_holons.resolve_target_token_to_head(&enabled)?;
    let enforcing_type = init.fixture_holons.resolve_target_token_to_head(&enforcing_type)?;
    reject_new_root(
        &mut init,
        &adopting,
        ExpectedValidationFinding {
            kind: ExpectedValidationKind::ConstraintViolation {
                code: "StringLengthOutOfRange".into(),
                constraint: enabled,
                constraint_type,
                descriptor: enforcing_type,
            },
            rule_key: Some("PropertyValueConformance.ValidationRule".into()),
            subject: ExpectedValidationSubject::Value("Code".into()),
        },
    )?;
    edit(&mut init, adopting, "Code", "abc".to_base_value())?;
    commit_roots(&mut init)?;
    finish(init)
}

/// The same adoption boundary for a rule without an implementation. Disabled permits its use,
/// while its Enabled successor fails closed only for holons of the type that binds it.
pub fn commit_rule_activation_continuity_fixture() -> Result<DancesTestCase, HolonError> {
    let mut init = start("Rule activation version continuity")?;
    let key = "RuleActivationContinuity.ValidationRule";
    let rule = extension_rule(&mut init, key, Some("Disabled"))?;
    let string = saved(
        &init.fixture_context,
        &mut init.test_case,
        &mut init.fixture_holons,
        "MapStringValueType.StringValueType",
    )?;
    let code_property =
        property(&mut init, "RuleActivationContinuity.Code", "Code", string, false, None)?;
    let record = record_type(&mut init, "RuleActivationContinuity.Record", code_property)?;
    let record = relate(
        &mut init.test_case,
        &mut init.fixture_holons,
        record,
        "ValidationBindings",
        rule.clone(),
    )?;
    let original = instance(&mut init, "RuleActivationContinuity.Original", &record, code("a"))?;
    commit_roots(&mut init)?;

    init.test_case.add_begin_transaction_step(None, None)?;
    let enabled = new_version(&mut init, &rule)?;
    let enabled = edit(&mut init, enabled, ACTIVATION, token("Enabled"))?;
    let enforcing = relinked_version(&mut init, &record, "ValidationBindings", &rule, &enabled)?;
    let successor = new_version(&mut init, &original)?;
    let successor = edit(&mut init, successor, "Code", "b".to_base_value())?;
    commit_versions(&mut init, vec![enabled, enforcing.clone(), successor.clone()])?;
    commit_later_successor(&mut init, &successor, "c")?;

    init.test_case.add_begin_transaction_step(None, None)?;
    let adopting = instance(&mut init, "RuleActivationContinuity.Adopting", &enforcing, code("a"))?;
    reject_new_root(
        &mut init,
        &adopting,
        ExpectedValidationFinding {
            kind: CommitValidationViolationKind::UnsupportedValidationRule.into(),
            rule_key: Some(key.into()),
            subject: ExpectedValidationSubject::Holon,
        },
    )?;
    // No correction of this holon can supply an implementation, so nothing more is committed.
    init.test_case.finalize(&init.fixture_context, &init.fixture_holons)?;
    Ok(init.test_case)
}

/// A missing activation and a disabled Always On rule are defects of the obligation itself.
pub fn commit_activation_declaration_fixture() -> Result<DancesTestCase, HolonError> {
    let mut init = start("Obligation activation declarations")?;
    let missing = extension_rule(&mut init, "ActivationDeclaration.ValidationRule", None)?;
    let always_on = saved(
        &init.fixture_context,
        &mut init.test_case,
        &mut init.fixture_holons,
        "EnumTokenNonRetroactivity.ValidationRule",
    )?;
    let disabled = new_version(&mut init, &always_on)?;
    let disabled = edit(&mut init, disabled, ACTIVATION, token("Disabled"))?;
    let invalid_activation = || ExpectedValidationFinding {
        kind: CommitValidationViolationKind::RuleViolation {
            code: "InvalidObligationActivation".into(),
        }
        .into(),
        rule_key: None,
        subject: ExpectedValidationSubject::Holon,
    };
    reject(
        &mut init,
        vec![
            (
                missing.clone(),
                vec![
                    invalid_activation(),
                    finding(
                        "DS-PROP-001",
                        "RequiredPropertyPresence",
                        ExpectedValidationSubject::Property(ACTIVATION.into()),
                    ),
                ],
            ),
            (disabled.clone(), vec![invalid_activation()]),
        ],
        3,
    )?;
    edit(&mut init, missing, ACTIVATION, token("Disabled"))?;
    // Publishing a Core rule successor would change key lookups for later fixtures.
    init.test_case.add_abandon_staged_changes_step(
        &mut init.fixture_holons,
        disabled,
        None,
        None,
    )?;
    commit_roots(&mut init)?;
    finish(init)
}
