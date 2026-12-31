use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

#[derive(Deserialize)]
struct BootstrapSelection {
    packages: Vec<SelectedPackage>,
}

#[derive(Deserialize)]
struct SelectedPackage {
    import_directory: String,
}

/// Reads precisely the canonical package directories selected for bootstrap.
fn canonical_documents() -> Result<Vec<Value>> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = repository.join("schema-src/core-schema-bootstrap-manifest.json");
    let selection: BootstrapSelection = serde_json::from_slice(&fs::read(&manifest)?)
        .with_context(|| format!("parsing {}", manifest.display()))?;
    ensure!(!selection.packages.is_empty(), "bootstrap must select canonical packages");
    let mut documents = Vec::new();
    for package in selection.packages {
        let directory = repository.join("generated/json-imports").join(package.import_directory);
        let mut imports = fs::read_dir(&directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        imports.retain(|path| path.extension().is_some_and(|extension| extension == "json"));
        imports.sort();
        ensure!(!imports.is_empty(), "no canonical imports in {}", directory.display());
        for path in imports {
            documents.push(
                serde_json::from_slice(&fs::read(&path)?)
                    .with_context(|| format!("parsing {}", path.display()))?,
            );
        }
    }
    Ok(documents)
}

/// Iterates canonical imports without repeating their container shape at each assertion.
fn holons(documents: &[Value]) -> impl Iterator<Item = &Value> {
    documents.iter().flat_map(|document| document["holons"].as_array().expect("canonical holons"))
}

/// Inheritance only spreads authored bindings, so their union is also the effective union.
/// No validation runtime or descriptor traversal is needed to inventory the canonical corpus.
fn authored_binding_placements(documents: &[Value]) -> BTreeSet<(String, String, String)> {
    let families: BTreeMap<_, _> = holons(documents)
        .filter_map(|holon| Some((holon["key"].as_str()?, holon["type"].as_str()?)))
        .collect();
    let mut bindings = BTreeSet::new();
    for document in documents {
        for holon in document["holons"].as_array().expect("canonical import must contain holons") {
            let Some(relationships) = holon.get("relationships") else { continue };
            for relationship in relationships.as_array().expect("relationships must be an array") {
                if relationship["name"] != "ValidationBindings" {
                    continue;
                }
                let targets = relationship["target"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(&relationship["target"]));
                for target in targets {
                    let key = target["$ref"].as_str().expect("canonical binding must name a rule");
                    bindings.insert((
                        key.into(),
                        families[key].into(),
                        holon["key"].as_str().expect("canonical descriptor key").into(),
                    ));
                }
            }
        }
    }
    bindings
}

fn authored_binding_inventory(documents: &[Value]) -> BTreeSet<String> {
    authored_binding_placements(documents).into_iter().map(|(key, _, _)| key).collect()
}

/// Hand-written Core expectations; never derive these from Rust registrations.
fn expected_rule_placements() -> BTreeSet<(String, String, String)> {
    [
        (
            "PropertyValueConformance.ValidationRule",
            "PropertyValidationRule.HolonType",
            "PropertyType.TypeDescriptor",
        ),
        (
            "RequiredPropertyPresence.ValidationRule",
            "PropertyValidationRule.HolonType",
            "PropertyType.TypeDescriptor",
        ),
        (
            "NoUndescribedProperties.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "KeyUniqueness.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "BaseValueKindMatchesString.ValidationRule",
            "StringValidationRule.HolonType",
            "StringValueType.ValueType",
        ),
        (
            "BaseValueKindMatchesInteger.ValidationRule",
            "IntegerValidationRule.HolonType",
            "IntegerValueType.ValueType",
        ),
        (
            "BaseValueKindMatchesBoolean.ValidationRule",
            "BooleanValidationRule.HolonType",
            "BooleanValueType.ValueType",
        ),
        (
            "BaseValueKindMatchesBytes.ValidationRule",
            "BytesValidationRule.HolonType",
            "BytesValueType.ValueType",
        ),
        (
            "BaseValueKindMatchesEnum.ValidationRule",
            "EnumValueValidationRule.HolonType",
            "EnumValueType.ValueType",
        ),
        (
            "EnumTokenMembership.ValidationRule",
            "EnumValueValidationRule.HolonType",
            "EnumValueType.ValueType",
        ),
        (
            "ConcreteDescribingType.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "UniquePropertyMemberBinding.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "AbstractMemberMinimumEnforcement.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "EnumMemberNamesUnique.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaEnumValueType.MetaValueType",
        ),
        (
            "DefaultsRequireRequiredProperties.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaPropertyType.MetaTypeDescriptor",
        ),
        (
            "DefaultValueConformance.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaPropertyType.MetaTypeDescriptor",
        ),
        (
            "AtMostOneDirectParent.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "AbstractPropertyParent.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "AcyclicExtendsLineage.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "ExtendsLineageTerminatesAtTypeDescriptor.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "UniqueTypeDescriptorRoot.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "LocalInstanceKindAnchorDesignation.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "InstanceKindAnchorsAreAbstract.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "TypeDescriptorRootKindException.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "DescribingCategoryCompatibility.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "DescriptorMetaTypeCorrespondence.ValidationRule",
            "HolonValidationRule.HolonType",
            "HolonType.TypeDescriptor",
        ),
        (
            "NoInheritedMemberRedeclaration.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "UniqueSemanticMemberNames.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "WellFormedEffectiveMemberDefinitions.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "ContractMemberKindCompatibility.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "InheritedValueConstraintNonRelaxation.ValidationRule",
            "HolonValidationRule.HolonType",
            "MetaTypeDescriptor.HolonType",
        ),
        (
            "SchemaDependenciesAcyclic.ValidationRule",
            "HolonValidationRule.HolonType",
            "Schema.HolonType",
        ),
    ]
    .into_iter()
    .map(|(key, family, declaring)| (key.into(), family.into(), declaring.into()))
    .collect()
}

fn expected_rule_keys() -> BTreeSet<String> {
    expected_rule_placements().into_iter().map(|(key, _, _)| key).collect()
}

fn require_expected_bindings(documents: &[Value]) -> Result<()> {
    let actual = authored_binding_placements(documents);
    let expected = expected_rule_placements();
    ensure!(
        actual == expected,
        "canonical ValidationBindings inventory differs: missing {:?}, unexpected {:?}",
        expected.difference(&actual).collect::<Vec<_>>(),
        actual.difference(&expected).collect::<Vec<_>>()
    );
    Ok(())
}

#[test]
fn canonical_corpus_binds_expected_rules_with_expected_families_and_declarations() -> Result<()> {
    require_expected_bindings(&canonical_documents()?)
}

/// Counts raw occurrences so duplicate edges cannot disappear into the placement set.
#[test]
fn scalar_activation_has_one_property_binding_and_the_expected_string_attachments() -> Result<()> {
    let documents = canonical_documents()?;
    for (relationship_name, target_key, source_key) in [
        (
            "ValidationBindings",
            "PropertyValueConformance.ValidationRule",
            "PropertyType.TypeDescriptor",
        ),
        ("Constraints", "Length16k.StringLengthConstraint", "MapStringValueType.StringValueType"),
        (
            "Constraints",
            "ValidSyntax.PositionalStringTemplateSyntaxConstraint",
            "PositionalStringTemplateValueType.MapStringValueType",
        ),
    ] {
        let mut sources = Vec::new();
        for holon in holons(&documents) {
            for relationship in holon["relationships"].as_array().into_iter().flatten() {
                if relationship["name"] != relationship_name {
                    continue;
                }
                let targets = relationship["target"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(&relationship["target"]));
                for target in targets {
                    if target["$ref"] == target_key {
                        sources.push(holon["key"].as_str().unwrap());
                    }
                }
            }
        }
        assert_eq!(sources, vec![source_key], "{relationship_name} -> {target_key}");
    }
    Ok(())
}

#[test]
fn template_string_property_selects_the_positional_template_value_type() -> Result<()> {
    let documents = canonical_documents()?;
    let property = holons(&documents)
        .find(|holon| holon["key"] == "TemplateString.PropertyType")
        .context("missing TemplateString.PropertyType")?;
    let mut value_types = property["relationships"]
        .as_array()
        .context("TemplateString.PropertyType has no relationships")?
        .iter()
        .filter(|relationship| relationship["name"] == "ValueType");
    let relationship =
        value_types.next().context("TemplateString.PropertyType has no ValueType")?;
    assert_eq!(
        relationship["target"],
        serde_json::json!([{ "$ref": "PositionalStringTemplateValueType.MapStringValueType" }])
    );
    assert!(value_types.next().is_none());
    assert_eq!(property["properties"]["IsValueRequired"], true);
    Ok(())
}

#[test]
fn inventory_rejects_a_removed_canonical_validation_binding() -> Result<()> {
    let mut documents = canonical_documents()?;
    require_expected_bindings(&documents)?;
    let bytes_rule = "BaseValueKindMatchesBytes.ValidationRule";
    let mut removed = 0;
    for document in &mut documents {
        for holon in document["holons"].as_array_mut().expect("canonical holons") {
            let Some(relationships) = holon.get_mut("relationships") else { continue };
            relationships.as_array_mut().expect("canonical relationships").retain(|relationship| {
                let is_bytes_binding = relationship["name"] == "ValidationBindings"
                    && relationship["target"].as_array().is_some_and(|targets| {
                        targets.len() == 1 && targets[0]["$ref"] == bytes_rule
                    });
                removed += usize::from(is_bytes_binding);
                !is_bytes_binding
            });
        }
    }
    assert_eq!(removed, 1, "remove the canonical Bytes binding edge");
    let error =
        require_expected_bindings(&documents).expect_err("a dropped rule must fail inventory");
    assert!(error.to_string().contains(bytes_rule));
    Ok(())
}

#[test]
fn schema_membership_bindings_preserve_directional_version_ownership() -> Result<()> {
    let documents = canonical_documents()?;
    for (key, binding) in [
        ("(SpaceProfile.HolonType)-[ProfileOfSpace]->(HolonSpace.HolonType)", "Version"),
        ("(HolonSpace.HolonType)-[HasSpaceProfile]->(SpaceProfile.HolonType)", "Lineage"),
        ("(Schema.HolonType)-[Components]->(TypeDescriptor)", "Lineage"),
        ("(Schema.HolonType)-[Rules]->(Rule.HolonType)", "Lineage"),
        ("(TypeDescriptor)-[ComponentOf]->(Schema.HolonType)", "Version"),
        ("(Rule.HolonType)-[RuleOf]->(Schema.HolonType)", "Version"),
        ("(HolonType.TypeDescriptor)-[OwnedBy]->(HolonSpace.HolonType)", "Lineage"),
        ("(HolonSpace.HolonType)-[Owns]->(HolonType.TypeDescriptor)", "Lineage"),
    ] {
        let holon = holons(&documents)
            .find(|holon| holon["key"] == key)
            .with_context(|| format!("missing relationship {key}"))?;
        // Omitted TargetBinding retains the kernel's Version default.
        assert_eq!(
            holon["properties"]
                .get("TargetBinding")
                .map(|literal| literal["EnumValue"]
                    .as_str()
                    .expect("TargetBinding must use an explicit EnumValue literal"))
                .unwrap_or("Version"),
            binding,
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn cross_schema_dependency_rule_is_retained_as_unbound_vocabulary() -> Result<()> {
    let documents = canonical_documents()?;
    let key = "CrossSchemaDependenciesDeclared.ValidationRule";
    let rule = holons(&documents)
        .find(|holon| holon["key"] == key)
        .context("DS-SCHEMA-002 vocabulary must remain available")?;
    assert_eq!(rule["properties"]["SemanticAuthority"], "DS-SCHEMA-002");
    assert!(!authored_binding_inventory(&documents).contains(key));
    // Declared cross-schema dependency coverage is temporarily unenforced until
    // SchemaDependency supplies local restoration inputs; DS-SCHEMA-001 stays bound.
    assert!(
        authored_binding_inventory(&documents).contains("SchemaDependenciesAcyclic.ValidationRule")
    );
    Ok(())
}

#[test]
fn key_uniqueness_is_holon_contextual_and_key_inputs_are_definitional() -> Result<()> {
    let documents = canonical_documents()?;
    let holons: Vec<_> = holons(&documents).collect();
    let rule = holons
        .iter()
        .find(|h| h["key"] == "KeyUniqueness.ValidationRule")
        .context("key uniqueness rule")?;
    assert_eq!(rule["properties"]["ValidationLevel"]["EnumValue"], "Holon");
    assert_eq!(rule["properties"]["DeterminismClass"]["EnumValue"], "Contextual");
    assert_eq!(rule["properties"]["SemanticAuthority"], "DS-KEY-006");
    assert_eq!(rule["type"], "HolonValidationRule.HolonType");
    assert!(rule["relationships"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["name"] == "RuleOf" && r["target"][0]["$ref"] == "MAP Core Schema-v0.0.15"));
    let level = holons
        .iter()
        .find(|h| h["key"] == "ValidationLevel.MapEnumValueType")
        .context("validation level")?;
    assert_eq!(level["properties"]["Description"], "Identifies the semantic unit whose invariants are evaluated by a ValidationRule, independent of the scope of data, graph traversal, or contextual dependencies required to evaluate the rule.");
    let root = holons
        .iter()
        .find(|h| h["key"] == "HolonType.TypeDescriptor")
        .context("Holon binding root")?;
    assert!(root["relationships"].as_array().unwrap().iter().any(|relationship| relationship
        ["name"]
        == "ValidationBindings"
        && relationship["target"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| target["$ref"] == "KeyUniqueness.ValidationRule")));
    for key in [
        "(HolonType.TypeDescriptor)-[InstanceKeyRule]->(KeyRuleType.HolonType)",
        "(FormatRule.KeyRuleType)-[TemplateParameters]->(PropertyType.TypeDescriptor)",
        "(RelationshipPairRule.KeyRuleType)-[FirstKeyRelationship]->(MetaRelationshipType.MetaTypeDescriptor)",
        "(RelationshipPairRule.KeyRuleType)-[SecondKeyRelationship]->(MetaRelationshipType.MetaTypeDescriptor)",
        "(TypeDescriptor)-[Extends]->(TypeDescriptor)",
        "(HolonType.TypeDescriptor)-[DescribedBy]->(TypeDescriptor)",
        "(RelationshipType.TypeDescriptor)-[SourceType]->(HolonType.TypeDescriptor)",
        "(RelationshipType.TypeDescriptor)-[TargetType]->(HolonType.TypeDescriptor)",
    ] {
        let relationship = holons
            .iter()
            .find(|h| h["key"] == key)
            .with_context(|| format!("key-producing relationship {key}"))?;
        assert_eq!(relationship["properties"]["IsDefinitional"], true, "{key}");
    }
    Ok(())
}

#[test]
fn inventory_rejects_wrong_families_and_moved_bindings_even_when_rule_keys_match() -> Result<()> {
    let key = "BaseValueKindMatchesBytes.ValidationRule";
    for wrong_family in [true, false] {
        let mut documents = canonical_documents()?;
        if wrong_family {
            let rule = documents
                .iter_mut()
                .flat_map(|document| document["holons"].as_array_mut().unwrap())
                .find(|holon| holon["key"] == key)
                .context("Bytes rule")?;
            rule["type"] = Value::String("StringValidationRule.HolonType".into());
        } else {
            let bytes_type = documents
                .iter_mut()
                .flat_map(|document| document["holons"].as_array_mut().unwrap())
                .find(|holon| holon["key"] == "BytesValueType.ValueType")
                .context("Bytes type")?;
            let relationships = bytes_type["relationships"].as_array_mut().unwrap();
            let index = relationships
                .iter()
                .position(|relationship| {
                    relationship["name"] == "ValidationBindings"
                        && relationship["target"][0]["$ref"] == key
                })
                .context("Bytes binding")?;
            let binding = relationships.remove(index);
            let integer_type = documents
                .iter_mut()
                .flat_map(|document| document["holons"].as_array_mut().unwrap())
                .find(|holon| holon["key"] == "IntegerValueType.ValueType")
                .context("Integer type")?;
            integer_type["relationships"].as_array_mut().unwrap().push(binding);
        }
        assert_eq!(authored_binding_inventory(&documents), expected_rule_keys());
        let error = require_expected_bindings(&documents)
            .expect_err("incorrect placement must fail inventory");
        assert!(error.to_string().contains(key));
    }
    Ok(())
}

/// Check authored descriptor and rule references before the much slower guest bootstrap.
/// Lookup through a transitive schema dependency does not authorize a direct reference.
fn require_direct_schema_dependencies(documents: &[Value]) -> Result<()> {
    use std::collections::BTreeMap;
    let holons: Vec<_> = holons(documents).collect();
    let mut owners = BTreeMap::new();
    let mut dependencies = BTreeMap::new();
    for holon in &holons {
        let key = holon["key"].as_str().context("canonical key")?;
        let relationships =
            holon["relationships"].as_array().map(Vec::as_slice).unwrap_or_default();
        if holon["type"] == "Schema.HolonType" {
            owners.insert(key, key);
            let declared: BTreeSet<_> = relationships
                .iter()
                .filter(|relationship| relationship["name"] == "DependsOn")
                .flat_map(|relationship| {
                    relationship["target"].as_array().expect("canonical targets")
                })
                .map(|target| target["$ref"].as_str().expect("canonical reference"))
                .collect();
            dependencies.insert(key, declared);
        }
        for relationship in relationships {
            if matches!(relationship["name"].as_str(), Some("ComponentOf" | "RuleOf")) {
                for target in relationship["target"].as_array().context("ownership targets")? {
                    let owner = target["$ref"].as_str().context("owning schema")?;
                    if let Some(previous) = owners.insert(key, owner) {
                        ensure!(previous == owner, "conflicting schema ownership for {key}");
                    }
                }
            }
        }
    }
    let mut missing = BTreeSet::new();
    for holon in holons {
        let key = holon["key"].as_str().context("canonical key")?;
        let Some(source_schema) = owners.get(key) else { continue };
        let declared = dependencies.get(source_schema).context("owning schema definition")?;
        let mut references = vec![holon["type"].as_str().context("canonical describing type")?];
        for relationship in holon["relationships"].as_array().map(Vec::as_slice).unwrap_or_default()
        {
            for target in relationship["target"].as_array().context("relationship targets")? {
                references.push(target["$ref"].as_str().context("relationship reference")?);
            }
        }
        for target in references {
            let Some(target_schema) = owners.get(target) else { continue };
            if source_schema != target_schema && !declared.contains(target_schema) {
                missing.insert(format!("{key} references {target}: {source_schema} must directly depend on {target_schema}"));
            }
        }
    }
    ensure!(missing.is_empty(), "missing direct schema dependencies: {missing:#?}");
    Ok(())
}

#[test]
fn canonical_descriptor_references_have_direct_schema_dependencies() -> Result<()> {
    require_direct_schema_dependencies(&canonical_documents()?)
}

#[test]
fn inventory_rejects_the_missing_design_token_dependency() -> Result<()> {
    let mut documents = canonical_documents()?;
    require_direct_schema_dependencies(&documents)?;
    let mut removed = false;
    for document in &mut documents {
        for holon in document["holons"].as_array_mut().expect("canonical holons") {
            if holon["key"] != "MAP DAHN Schema-v0.1.5" {
                continue;
            }
            for relationship in holon["relationships"].as_array_mut().expect("schema relationships")
            {
                if relationship["name"] != "DependsOn" {
                    continue;
                }
                relationship["target"].as_array_mut().expect("dependency targets").retain(
                    |target| {
                        let keep = target["$ref"] != "MAP Design Tokens Schema-v0.1.4";
                        removed |= !keep;
                        keep
                    },
                );
            }
        }
    }
    ensure!(removed, "regression fixture must remove the direct Design Token dependency");
    let error = require_direct_schema_dependencies(&documents)
        .expect_err("Visualizer token references require the direct Design Token dependency");
    ensure!(error.to_string().contains("DesignToken.HolonType"), "unexpected finding: {error}");
    Ok(())
}

#[test]
fn enum_variant_anchors_select_the_variant_meta_type() -> Result<()> {
    let documents = canonical_documents()?;
    for key in ["EnumVariantValueType.ValueType", "MapEnumVariantValueType.EnumVariantValueType"] {
        let mut anchors = holons(&documents).filter(|holon| holon["key"] == key);
        let anchor = anchors.next().with_context(|| format!("missing variant anchor {key}"))?;
        assert!(anchors.next().is_none(), "duplicate variant anchor {key}");
        assert_eq!(anchor["type"], "MetaEnumVariantValueType.MetaValueType", "{key}");
        assert_eq!(anchor["properties"]["IsAbstractType"], true, "{key}");
        assert_eq!(anchor["properties"]["TypeName"], key.split('.').next().unwrap(), "{key}");
    }
    Ok(())
}

#[test]
fn enum_ownership_binds_members_by_version_and_owner_by_lineage() -> Result<()> {
    let documents = canonical_documents()?;
    for (name, binding, cardinality) in [
        ("Variants", "Version", "ZeroOrMore.CardinalityConstraint"),
        ("VariantOf", "Lineage", "ExactlyOne.CardinalityConstraint"),
    ] {
        let mut relationships =
            holons(&documents).filter(|holon| holon["properties"]["TypeName"] == name);
        let relationship =
            relationships.next().with_context(|| format!("missing relationship {name}"))?;
        assert!(relationships.next().is_none(), "duplicate relationship {name}");
        // Omitted TargetBinding retains the kernel's Version default.
        assert_eq!(
            relationship["properties"]
                .get("TargetBinding")
                .map(|literal| literal["EnumValue"]
                    .as_str()
                    .expect("TargetBinding must use an explicit EnumValue literal"))
                .unwrap_or("Version"),
            binding,
            "{name}"
        );
        assert!(
            relationship["relationships"]
                .as_array()
                .with_context(|| format!("{name} relationships"))?
                .iter()
                .any(|edge| edge["name"] == "Constraints"
                    && edge["target"][0]["$ref"] == cardinality),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn enum_non_retroactivity_is_retained_as_unbound_vocabulary() -> Result<()> {
    let documents = canonical_documents()?;
    let key = "EnumTokenNonRetroactivity.ValidationRule";
    let rule = holons(&documents)
        .find(|holon| holon["key"] == key)
        .context("DS-ENUM-003 vocabulary must remain available")?;
    assert_eq!(rule["properties"]["SemanticAuthority"], "DS-ENUM-003");
    assert!(!authored_binding_inventory(&documents).contains(key));
    for (key, level) in [
        ("EnumMemberNamesUnique.ValidationRule", "Holon"),
        ("EnumTokenMembership.ValidationRule", "Value"),
    ] {
        let rule = holons(&documents).find(|holon| holon["key"] == key).context("enum rule")?;
        assert_eq!(rule["properties"]["ValidationLevel"]["EnumValue"], level);
        assert_eq!(rule["properties"]["DeterminismClass"]["EnumValue"], "Deterministic");
    }
    Ok(())
}

#[test]
fn default_declaration_rules_are_deterministic_holon_rules() -> Result<()> {
    let documents = canonical_documents()?;
    for key in [
        "DefaultsRequireRequiredProperties.ValidationRule",
        "DefaultValueConformance.ValidationRule",
    ] {
        let rule = holons(&documents)
            .find(|holon| holon["key"] == key)
            .context("default declaration rule")?;
        assert_eq!(rule["properties"]["ValidationLevel"]["EnumValue"], "Holon");
        assert_eq!(rule["properties"]["DeterminismClass"]["EnumValue"], "Deterministic");
    }
    Ok(())
}

/// Checks the actual bootstrap corpus across package boundaries, including unused definitions.
#[test]
fn bootstrap_holons_have_concrete_describing_types() -> Result<()> {
    let documents = canonical_documents()?;
    let definitions: BTreeMap<_, _> =
        holons(&documents).filter_map(|holon| Some((holon["key"].as_str()?, holon))).collect();
    let mut abstract_describers = Vec::new();
    for holon in holons(&documents) {
        let key = holon["key"].as_str().context("holon key")?;
        let type_key = holon["type"].as_str().context("describing type")?;
        let descriptor = definitions
            .get(type_key)
            .with_context(|| format!("{key} describes itself through missing {type_key}"))?;
        if descriptor["properties"]["IsAbstractType"] == true {
            abstract_describers.push(format!("{key} is described by abstract {type_key}"));
        }
    }
    ensure!(abstract_describers.is_empty(), "{}", abstract_describers.join("\n"));
    Ok(())
}

/// Reads authored forward occurrences without inventing inverse or inherited facts.
fn relationship_targets<'a>(holon: &'a Value, name: &str) -> Vec<&'a str> {
    holon["relationships"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| edge["name"] == name)
        .flat_map(|edge| edge["target"].as_array().unwrap())
        .map(|target| target["$ref"].as_str().unwrap())
        .collect()
}

#[test]
fn canonical_key_rule_instances_have_core_provenance_and_inherit_described_type_keys() -> Result<()>
{
    let documents = canonical_documents()?;
    let all: BTreeMap<_, _> = holons(&documents).map(|h| (h["key"].as_str().unwrap(), h)).collect();
    let strategies = [
        "NoneRule",
        "TypeNameRule",
        "SchemaNameRule",
        "EnumVariantRule",
        "RelationshipRule",
        "ExtendedTypeRule",
        "DescribedTypeRule",
        "ConstraintInstanceRule",
    ];
    assert_eq!(all.keys().filter(|key| key.starts_with("Canonical.")).count(), strategies.len());
    for strategy in strategies {
        let key = format!("Canonical.{strategy}");
        let instance = all.get(key.as_str()).with_context(|| key.clone())?;
        assert_eq!(instance["type"], format!("{strategy}.KeyRuleType"));
        assert_eq!(instance["properties"]["TypeName"], "Canonical");
        assert_eq!(relationship_targets(instance, "RuleOf"), ["MAP Core Schema-v0.0.15"]);
        assert!(relationship_targets(instance, "ComponentOf").is_empty());
        assert_eq!(
            relationship_targets(all[format!("{strategy}.KeyRuleType").as_str()], "Extends"),
            ["KeyRuleType.HolonType"]
        );
    }
    let anchor = all["KeyRuleType.HolonType"];
    assert_eq!(relationship_targets(anchor, "InstanceKeyRule"), ["Canonical.DescribedTypeRule"]);
    assert_eq!(relationship_targets(anchor, "InstanceProperties"), ["TypeName.PropertyType"]);
    assert_eq!(all["TypeName.PropertyType"]["properties"]["IsValueRequired"], true);
    let format = all["FormatRule.KeyRuleType"];
    assert!(relationship_targets(format, "InstanceKeyRule").is_empty());
    assert_eq!(relationship_targets(format, "InstanceProperties"), ["TemplateString.PropertyType"]);
    assert_eq!(relationship_targets(format, "Extends"), ["KeyRuleType.HolonType"]);
    Ok(())
}

#[test]
fn authored_key_rule_selections_use_instances_and_preserve_configured_selections() -> Result<()> {
    let mut documents = canonical_documents()?;
    let tests = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../generated/json-imports/test");
    for entry in fs::read_dir(tests)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "json") {
            documents.push(serde_json::from_slice(&fs::read(path)?)?);
        }
    }
    let all: BTreeMap<_, _> = holons(&documents).map(|h| (h["key"].as_str().unwrap(), h)).collect();
    let configured = BTreeMap::from([
        ("HolonSpace.HolonType", "Canonical.NoneRule"),
        ("SpaceProfile.HolonType", "Canonical.NoneRule"),
        ("PersonAgent.BioSocialAgent", "Canonical.NoneRule"),
        ("DanceImplementation.HolonType", "ImplementationName.FormatRule"),
        ("ThemeTokenAssignment.HolonType", "ThemeTokenAssignmentPairRule.RelationshipPairRule"),
    ]);
    let mut selected = BTreeMap::new();
    let mut canonical_selections = 0;
    for (key, subject) in &all {
        let targets = relationship_targets(subject, "InstanceKeyRule");
        if targets.is_empty() {
            continue;
        }
        assert_eq!(targets.len(), 1, "{key}");
        let target = targets[0];
        if let Some(expected) = configured.get(key) {
            assert_eq!(target, *expected, "{key}");
            selected.insert(*key, target);
        } else {
            assert!(target.starts_with("Canonical."), "{key} selects {target}");
            canonical_selections += 1;
        }
        let instance =
            all.get(target).with_context(|| format!("missing selected instance {target}"))?;
        assert!(
            relationship_targets(instance, "Extends").is_empty(),
            "{target} must be an instance"
        );
        assert!(instance["type"].as_str().unwrap().ends_with(".KeyRuleType"), "{target}");
    }
    assert_eq!(selected, configured);
    assert_eq!(canonical_selections, 17);
    Ok(())
}

#[test]
fn relationship_pair_vocabulary_is_core_owned_and_theme_configuration_stays_bounded() -> Result<()>
{
    let documents = canonical_documents()?;
    let all: BTreeMap<_, _> = holons(&documents).map(|h| (h["key"].as_str().unwrap(), h)).collect();
    let pair = all["RelationshipPairRule.KeyRuleType"];
    assert_eq!(relationship_targets(pair, "ComponentOf"), ["MAP Core Schema-v0.0.15"]);
    assert_eq!(relationship_targets(pair, "Extends"), ["KeyRuleType.HolonType"]);
    assert_eq!(relationship_targets(pair, "InstanceProperties"), ["TemplateString.PropertyType"]);
    let mut selectors = Vec::new();
    for name in ["FirstKeyRelationship", "SecondKeyRelationship"] {
        let key = format!("(RelationshipPairRule.KeyRuleType)-[{name}]->(MetaRelationshipType.MetaTypeDescriptor)");
        let selector = all[key.as_str()];
        assert_eq!(selector["type"], "MetaDeclaredRelationshipType.MetaRelationshipType");
        assert_eq!(selector["properties"]["IsDefinitional"], true);
        assert!(selector["properties"]["DisplayName"]
            .as_str()
            .is_some_and(|name| !name.is_empty()));
        assert_eq!(
            selector["properties"]
                .get("TargetBinding")
                .map(|literal| literal["EnumValue"]
                    .as_str()
                    .expect("TargetBinding must use an explicit EnumValue literal"))
                .unwrap_or("Version"),
            "Version"
        );
        assert_eq!(selector["properties"]["DeletionSemantic"]["EnumValue"], "Block");
        assert_eq!(
            relationship_targets(selector, "Constraints"),
            ["ExactlyOne.CardinalityConstraint"]
        );
        assert_eq!(
            relationship_targets(selector, "SourceType"),
            ["RelationshipPairRule.KeyRuleType"]
        );
        assert_eq!(
            relationship_targets(selector, "TargetType"),
            ["MetaRelationshipType.MetaTypeDescriptor"]
        );
        assert_eq!(relationship_targets(selector, "ComponentOf"), ["MAP Core Schema-v0.0.15"]);
        let inverse_key = format!("(MetaRelationshipType.MetaTypeDescriptor)-[{name}For]->(RelationshipPairRule.KeyRuleType)");
        assert_eq!(relationship_targets(selector, "HasInverse"), [inverse_key.as_str()]);
        let inverse = all[inverse_key.as_str()];
        assert_eq!(inverse["type"], "MetaInverseRelationshipType.MetaRelationshipType");
        assert!(inverse["properties"]["DisplayName"].as_str().is_some_and(|name| !name.is_empty()));
        assert_eq!(inverse["properties"]["DeletionSemantic"]["EnumValue"], "Block");
        assert_eq!(
            relationship_targets(inverse, "SourceType"),
            ["MetaRelationshipType.MetaTypeDescriptor"]
        );
        assert_eq!(
            relationship_targets(inverse, "TargetType"),
            ["RelationshipPairRule.KeyRuleType"]
        );
        assert_eq!(relationship_targets(inverse, "ComponentOf"), ["MAP Core Schema-v0.0.15"]);
        assert_eq!(
            relationship_targets(inverse, "Constraints"),
            ["ZeroOrMore.CardinalityConstraint"]
        );
        assert!(relationship_targets(inverse, "InverseOf").is_empty());
        selectors.push(key);
    }
    assert_eq!(relationship_targets(pair, "InstanceRelationships"), selectors);
    let theme = all["ThemeTokenAssignmentPairRule.RelationshipPairRule"];
    assert_eq!(theme["type"], "RelationshipPairRule.KeyRuleType");
    assert_eq!(theme["properties"]["TypeName"], "ThemeTokenAssignmentPairRule");
    assert_eq!(theme["properties"]["TemplateString"], "{0}.{1}.ThemeTokenAssignment");
    assert_eq!(relationship_targets(theme, "RuleOf"), ["MAP Theme Schema-v0.1.4"]);
    for name in ["FirstKeyRelationship", "SecondKeyRelationship"] {
        assert!(relationship_targets(theme, name).is_empty());
    }
    Ok(())
}

/// Reads every tracked schema import, including packages and test schemas outside the bootstrap.
fn all_authored_documents() -> Result<Vec<Value>> {
    let generated = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../generated");
    let mut pending = Vec::new();
    for root in ["json-imports", "house-troupe", "visualizer-commons"] {
        // Loose files directly under a root are untracked build output, not packages.
        for entry in fs::read_dir(generated.join(root))? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    let mut documents = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "json") {
                documents.push(
                    serde_json::from_slice(&fs::read(&path)?)
                        .with_context(|| format!("parsing {}", path.display()))?,
                );
            }
        }
    }
    Ok(documents)
}

/// Finds Rules, configured Constraints and KeyRules by type lineage, so an obligation
/// from a new family or package cannot be overlooked. A missing value stays visible.
fn authored_activations(documents: &[Value]) -> Result<BTreeMap<String, Option<String>>> {
    let definitions: BTreeMap<_, _> = holons(documents)
        .map(|holon| Ok((holon["key"].as_str().context("canonical key")?, holon)))
        .collect::<Result<_>>()?;
    let mut activations = BTreeMap::new();
    for holon in holons(documents) {
        let key = holon["key"].as_str().context("canonical key")?;
        let mut visited = BTreeSet::new();
        let mut current = holon["type"].as_str();
        while let Some(descriptor) = current {
            ensure!(visited.insert(descriptor), "{key} has a cyclic type lineage");
            if descriptor == "Rule.HolonType" {
                let value = holon["properties"]["ValidationActivation"]["EnumValue"]
                    .as_str()
                    .map(Into::into);
                ensure!(
                    activations.insert(key.to_string(), value).is_none(),
                    "{key} is defined twice"
                );
                break;
            }
            let definition = definitions
                .get(descriptor)
                .with_context(|| format!("missing type {descriptor}"))?;
            current = relationship_targets(definition, "Extends").first().copied();
        }
    }
    Ok(activations)
}

/// Hand-written expectations; never derive these from runtime policy or registrations.
fn expected_activations() -> BTreeMap<String, Option<String>> {
    let enabled = [
        // Always enforced.
        "AtMostOneDirectParent.ValidationRule",
        "AbstractPropertyParent.ValidationRule",
        "AcyclicExtendsLineage.ValidationRule",
        "ExtendsLineageTerminatesAtTypeDescriptor.ValidationRule",
        "UniqueTypeDescriptorRoot.ValidationRule",
        "SchemaDependenciesAcyclic.ValidationRule",
        "LocalInstanceKindAnchorDesignation.ValidationRule",
        "InstanceKindAnchorsAreAbstract.ValidationRule",
        "TypeDescriptorRootKindException.ValidationRule",
        "DescribingCategoryCompatibility.ValidationRule",
        "DescriptorMetaTypeCorrespondence.ValidationRule",
        "NoInheritedMemberRedeclaration.ValidationRule",
        "UniqueSemanticMemberNames.ValidationRule",
        "WellFormedEffectiveMemberDefinitions.ValidationRule",
        "ContractMemberKindCompatibility.ValidationRule",
        "InheritedValueConstraintNonRelaxation.ValidationRule",
        "AbstractMemberMinimumEnforcement.ValidationRule",
        "UniquePropertyMemberBinding.ValidationRule",
        "EnumTokenNonRetroactivity.ValidationRule",
        // Switchable, with delivered enforcement.
        "DefaultsRequireRequiredProperties.ValidationRule",
        "DefaultValueConformance.ValidationRule",
        "EnumMemberNamesUnique.ValidationRule",
        "ConcreteDescribingType.ValidationRule",
        "KeyUniqueness.ValidationRule",
        "NoUndescribedProperties.ValidationRule",
        "RequiredPropertyPresence.ValidationRule",
        "PropertyValueConformance.ValidationRule",
        "BaseValueKindMatchesString.ValidationRule",
        "BaseValueKindMatchesInteger.ValidationRule",
        "BaseValueKindMatchesBoolean.ValidationRule",
        "BaseValueKindMatchesEnum.ValidationRule",
        "BaseValueKindMatchesBytes.ValidationRule",
        "EnumTokenMembership.ValidationRule",
        "Length16k.StringLengthConstraint",
        "ValidSyntax.PositionalStringTemplateSyntaxConstraint",
        "ShortText.StringLengthConstraint",
        "SignedScore.NumericRangeConstraint",
        "ShortBytes.BytesLengthConstraint",
    ];
    let disabled = [
        "CrossSchemaDependenciesDeclared.ValidationRule",
        "InverseEndpointCorrespondence.ValidationRule",
        "DirectionalDeletionDeclarations.ValidationRule",
        "RelationshipDescriptorPairing.ValidationRule",
        "EffectiveKeyRuleSelection.ValidationRule",
        "KeyRuleTargetCompatibility.ValidationRule",
        "ExplicitKeylessBaseline.ValidationRule",
        "ExplicitKeylessness.ValidationRule",
        "KeyPresenceAndValue.ValidationRule",
        "RelationshipOccurrenceGrouping.ValidationRule",
        "RelationshipOccurrenceBinding.ValidationRule",
        "RelationshipEndpointCompatibility.ValidationRule",
        "RelationshipCollectionPolicy.ValidationRule",
        "AdditionalRelationshipPolicy.ValidationRule",
        "ThemeTokenAssignmentPairUniqueness.ValidationRule",
        "ThemeTokenAssignmentDesignTokenType.ValidationRule",
        "ThemeCompleteDesignTokenCoverage.ValidationRule",
        "ZeroOrMore.CardinalityConstraint",
        "ExactlyOne.CardinalityConstraint",
        "ZeroOrOne.CardinalityConstraint",
        "OneOrMore.CardinalityConstraint",
        "OneToFive.CardinalityConstraint",
        "Canonical.NoneRule",
        "Canonical.TypeNameRule",
        "Canonical.SchemaNameRule",
        "Canonical.EnumVariantRule",
        "Canonical.RelationshipRule",
        "Canonical.ExtendedTypeRule",
        "Canonical.DescribedTypeRule",
        "Canonical.ConstraintInstanceRule",
        "ThemeTokenAssignmentPairRule.RelationshipPairRule",
        "ImplementationName.FormatRule",
        "PersonAgentName.FormatRule",
    ];
    enabled
        .into_iter()
        .map(|key| (key, "Enabled"))
        .chain(disabled.into_iter().map(|key| (key, "Disabled")))
        .map(|(key, value)| (key.into(), Some(value.into())))
        .collect()
}

#[test]
fn every_authored_obligation_carries_its_expected_activation() -> Result<()> {
    assert_eq!(authored_activations(&all_authored_documents()?)?, expected_activations());
    Ok(())
}

#[test]
fn activation_inventory_exposes_an_obligation_without_a_value() -> Result<()> {
    let key = "OneToFive.CardinalityConstraint";
    let mut documents = all_authored_documents()?;
    documents
        .iter_mut()
        .flat_map(|document| document["holons"].as_array_mut().unwrap())
        .find(|holon| holon["key"] == key)
        .context("extension constraint")?["properties"]
        .as_object_mut()
        .unwrap()
        .remove("ValidationActivation")
        .context("authored activation")?;
    assert_eq!(authored_activations(&documents)?[key], None);
    Ok(())
}

#[test]
fn activation_is_a_required_rule_property_without_a_default() -> Result<()> {
    let documents = canonical_documents()?;
    let all: BTreeMap<_, _> = holons(&documents).map(|h| (h["key"].as_str().unwrap(), h)).collect();
    assert_eq!(
        relationship_targets(all["Rule.HolonType"], "InstanceProperties"),
        ["ValidationActivation.PropertyType"]
    );
    let property = all["ValidationActivation.PropertyType"];
    assert_eq!(property["properties"]["IsValueRequired"], true);
    assert!(property["properties"].get("DefaultValue").is_none());
    assert_eq!(
        relationship_targets(property, "ValueType"),
        ["ValidationActivation.MapEnumValueType"]
    );
    assert_eq!(
        relationship_targets(all["ValidationActivation.MapEnumValueType"], "Variants"),
        [
            "ValidationActivation.MapEnumValueType.Enabled",
            "ValidationActivation.MapEnumValueType.Disabled"
        ]
    );
    Ok(())
}
