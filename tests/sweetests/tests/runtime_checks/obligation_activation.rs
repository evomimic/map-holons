//! Bootstrapped activation values and the current boundary of key rules.
use core_types::{CommitValidationViolationKind, ContentSet, FileData};
use holons_core::descriptors::{compose_key, KeyComposition};
use holons_prelude::prelude::*;
use map_commands_contract::{
    MapCommand, MapResult, SpaceCommand, TransactionAction, TransactionCommand,
};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use serde_json::{json, Value};
use std::sync::Arc;

const STATES: [&str; 2] = ["Disabled", "Enabled"];

async fn begin(runtime: &Runtime) -> Arc<TransactionContext> {
    let result = runtime
        .execute_command(
            MapCommand::Space(SpaceCommand::BeginTransaction),
            ExecutionPolicy::default(),
        )
        .await
        .unwrap();
    let MapResult::TransactionCreated { tx_id } = result else { panic!("expected transaction") };
    runtime.session().get_transaction(&tx_id).unwrap()
}

/// Imports through the public loader, whose Commit applies ordinary validation.
async fn load(runtime: &Runtime, holons: Vec<Value>, expected: &str) -> Arc<TransactionContext> {
    let context = begin(runtime).await;
    let content_set = ContentSet {
        files_to_load: vec![FileData {
            filename: "obligation-activation.json".into(),
            raw_contents: json!({ "holons": holons }).to_string(),
        }],
    };
    let result = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: context.clone(),
                action: TransactionAction::LoadHolons { content_set },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .unwrap();
    let MapResult::Reference(response) = result else { panic!("expected loader response") };
    let findings: Vec<_> = context
        .staged_references()
        .unwrap()
        .iter()
        .map(|candidate| candidate.validation_findings().unwrap())
        .collect();
    assert_eq!(
        response.property_value(CorePropertyTypeName::LoadCommitStatus).unwrap(),
        Some(expected.to_base_value()),
        "errors {:?}, findings {findings:#?}",
        response.property_value(CorePropertyTypeName::ErrorCount)
    );
    context
}

pub async fn bootstrap_persists_authored_activation(runtime: &Runtime) {
    let context = begin(runtime).await;
    for (key, expected) in [
        ("Length16k.StringLengthConstraint", "Enabled"),
        ("ZeroOrMore.CardinalityConstraint", "Disabled"),
        ("Canonical.TypeNameRule", "Disabled"),
    ] {
        let obligation = context.lookup().get_saved_holon_by_key(&MapString(key.into())).unwrap();
        assert_eq!(
            obligation.property_value(CorePropertyTypeName::ValidationActivation).unwrap(),
            Some(MapEnumValue(expected.into()).to_base_value()),
            "{key}"
        );
    }
    runtime.session().archive_transaction(&context.tx_id()).unwrap();
}

fn header(name: &str) -> Value {
    json!({
        "TypeName": name, "TypeNamePlural": format!("{name}s"), "DisplayName": name,
        "DisplayNamePlural": format!("{name}s"), "Description": "Key rule activation"
    })
}

fn reference(name: &str, target: &str) -> Value {
    json!({ "name": name, "target": [{ "$ref": target }] })
}

/// Transitional: an Enabled key rule is accepted although nothing enforces key conformance.
/// Selection, composition and key uniqueness do not depend on its activation. The explicit
/// keys deliberately differ from the composed ones, so enforcing conformance fails here. When
/// key conformance is implemented, replace the Enabled expectations with that enforcement.
pub async fn key_rules_compose_and_commit_regardless_of_activation(runtime: &Runtime) {
    let schema = "MAP Core Schema-v0.0.15";
    let property = "KeyActivationCode.PropertyType";
    let mut fields = header("KeyActivationCode");
    fields["IsValueRequired"] = json!(true);
    let mut definitions = vec![json!({
        "key": property, "type": "MetaPropertyType.MetaTypeDescriptor", "properties": fields,
        "relationships": [
            reference("Extends", "PropertyType.TypeDescriptor"),
            reference("ComponentOf", schema),
            reference("ValueType", "MapStringValueType.StringValueType")
        ]
    })];
    let mut instances = Vec::new();
    for state in STATES {
        let rule = format!("KeyActivation{state}.FormatRule");
        let record = format!("KeyActivation{state}.HolonType");
        definitions.push(json!({
            "key": rule, "type": "FormatRule.KeyRuleType",
            "properties": {
                "TypeName": format!("KeyActivation{state}"),
                "TemplateString": format!("KeyActivation{state}.{{0}}"),
                "ValidationActivation": { "EnumValue": state }
            },
            "relationships": [
                reference("RuleOf", schema),
                reference("TemplateParameters", property)
            ]
        }));
        definitions.push(json!({
            "key": record, "type": "MetaHolonType.MetaTypeDescriptor",
            "properties": header(&format!("KeyActivation{state}")),
            "relationships": [
                reference("Extends", "HolonType.TypeDescriptor"),
                reference("ComponentOf", schema),
                reference("InstanceProperties", property),
                reference("InstanceKeyRule", &rule)
            ]
        }));
        instances.push(json!({
            "key": format!("KeyActivation{state}.Explicit"), "type": record,
            "properties": { "KeyActivationCode": "One" }, "relationships": []
        }));
    }
    load(runtime, definitions, "Complete").await;
    load(runtime, instances.clone(), "Complete").await;

    let context = begin(runtime).await;
    for state in STATES {
        let key = MapString(format!("KeyActivation{state}.Explicit"));
        let record = context.lookup().get_saved_holon_by_key(&key).unwrap();
        assert_eq!(
            compose_key(&HolonReference::Smart(record)).unwrap(),
            KeyComposition::Keyed(MapString(format!("KeyActivation{state}.One"))),
            "{state}"
        );
    }
    runtime.session().archive_transaction(&context.tx_id()).unwrap();

    // Key uniqueness still applies to the explicit keys of both.
    let context = load(runtime, instances, "Rejected").await;
    let candidates = context.staged_references().unwrap();
    assert_eq!(candidates.len(), STATES.len());
    for candidate in candidates {
        let kinds: Vec<_> = candidate
            .validation_findings()
            .unwrap()
            .into_iter()
            .map(|finding| finding.kind)
            .collect();
        assert_eq!(
            kinds,
            [CommitValidationViolationKind::RuleViolation { code: "DS-KEY-006".into() }]
        );
    }
    runtime.session().dispose_transaction(&context.tx_id()).await.unwrap();
}
