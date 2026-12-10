use super::*;
use core_types::{HolonId, LocalId};
use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
use holons_core::core_shared_objects::{Holon, ServiceRoutingPolicy};
use holons_core::reference_layer::HolonServiceApi;
use std::any::Any;

#[derive(Debug)]
struct NoStorage;

impl HolonServiceApi for NoStorage {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn construct_derived_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::descriptors::DerivedDescriptor, HolonError> {
        holons_core::descriptors::construct_derived_descriptor(context, target)
    }
    fn get_saved_holon_by_key_internal(
        &self,
        _: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<SmartReference, HolonError> {
        Err(HolonError::HolonNotFound(format!("missing fixture definition {key}")))
    }
    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        panic!("unexpected commit")
    }
    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        panic!("unexpected delete")
    }
    fn fetch_all_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        panic!("unexpected storage read")
    }
    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<Holon, HolonError> {
        panic!("unexpected storage read")
    }
    fn fetch_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        panic!("unexpected storage read")
    }
    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        panic!("unexpected storage read")
    }
    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        panic!("unexpected recursive load")
    }
}

fn context() -> Arc<TransactionContext> {
    let space = HolonSpaceManager::new_with_managers(
        None,
        Arc::new(NoStorage),
        None,
        ServiceRoutingPolicy::BlockExternal,
    );
    let context = space.get_transaction_manager().open_public_transaction(space.clone()).unwrap();
    node(&context, "DerivedDescriptor.HolonType", "DerivedDescriptor").unwrap();
    let root = node(&context, "TypeDescriptor", "TypeDescriptor").unwrap();
    let mut value = node(&context, "ValueType.TypeDescriptor", "ValueType").unwrap();
    relate(&mut value, "Extends", &root).unwrap();
    for (key, name) in [
        ("BaseValueValueType.ValueType", "BaseValueValueType"),
        ("EnumValueType.ValueType", "EnumValueType"),
        ("StringValueType.ValueType", "StringValueType"),
        ("BytesValueType.ValueType", "BytesValueType"),
        ("ValueArrayValueType.ValueType", "ValueArrayValueType"),
    ] {
        let mut anchor = node(&context, key, name).unwrap();
        anchor.with_property_value("DefinesInstanceTypeKind", true).unwrap();
        relate(&mut anchor, "Extends", &value).unwrap();
    }
    let mut property = node(&context, "PropertyType.TypeDescriptor", "PropertyType").unwrap();
    relate(&mut property, "Extends", &root).unwrap();
    let broad = context
        .staged_references()
        .unwrap()
        .into_iter()
        .find(|r| r.key().unwrap().unwrap().0 == "BaseValueValueType.ValueType")
        .unwrap();
    let mut default = node(&context, "DefaultValue.PropertyType", "DefaultValue").unwrap();
    relate(&mut default, "Extends", &property).unwrap();
    relate(&mut default, "ValueType", &broad).unwrap();
    context
}

/// Treats this unit fixture's staged graph as its authored import source set.
fn complete_loaded_values(
    context: &Arc<TransactionContext>,
) -> Result<Vec<ErrorWithContext>, HolonError> {
    let sources = context
        .staged_references()?
        .into_iter()
        .map(|reference| {
            let key = reference.key()?.expect("fixture source key");
            Ok((reference, key))
        })
        .collect::<Result<Vec<_>, HolonError>>()?;
    super::complete_loaded_values(context, &sources)
}

fn node(
    context: &Arc<TransactionContext>,
    key: &str,
    name: &str,
) -> Result<StagedReference, HolonError> {
    if let Some(mut existing) = context
        .staged_references()?
        .into_iter()
        .find(|r| r.key().ok().flatten().is_some_and(|k| k.0 == key))
    {
        existing.with_property_value("TypeName", name)?;
        return Ok(existing);
    }
    let mut transient = context.mutation().new_holon(Some(MapString(key.into())))?;
    transient
        .with_property_value("TypeName", name)?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    let mut staged = context.mutation().stage_new_holon(transient)?;
    if key == "Text.ValueType" {
        let anchor = node(context, "StringValueType.ValueType", "StringValueType")?;
        relate(&mut staged, "Extends", &anchor)?;
    }
    Ok(staged)
}

fn relate(
    source: &mut StagedReference,
    relationship: &str,
    target: &StagedReference,
) -> Result<(), HolonError> {
    source.add_related_holons(relationship, vec![target.clone().into()])?;
    Ok(())
}

fn property(
    context: &Arc<TransactionContext>,
    name: &str,
    family: &StagedReference,
    value: &StagedReference,
) -> Result<StagedReference, HolonError> {
    let mut p = node(context, &format!("{name}.PropertyType"), name)?;
    p.with_property_value("IsValueRequired", false)?;
    relate(&mut p, "Extends", family)?;
    relate(&mut p, "ValueType", value)?;
    Ok(p)
}

#[test]
fn completion_materializes_imported_tokens_and_inherited_defaults_without_coercing_other_values(
) -> Result<(), HolonError> {
    let context = context();
    // Create the subject before its descriptors, as happens during bootstrap Pass 1.
    let mut subject = node(&context, "subject", "Subject")?;
    let enum_root = node(&context, "EnumValueType.ValueType", "RenamedEnumFamily")?;
    let property_root = node(&context, "PropertyType.TypeDescriptor", "Property")?;
    let mut enum_type = node(&context, "Example.ValueType", "Example")?;
    relate(&mut enum_type, "Extends", &enum_root)?;
    let string_type = node(&context, "Text.ValueType", "String")?;
    let mut owner = node(&context, "Owner.HolonType", "Owner")?;
    let mut base = property(&context, "BaseChoice", &property_root, &enum_type)?;
    base.with_property_value("IsValueRequired", true)?
        .with_property_value("DefaultValue", "Version")?;
    let mut inherited = property(&context, "InheritedChoice", &base, &enum_type)?;
    inherited.with_property_value("IsValueRequired", true)?;
    for name in ["AuthoredChoice", "NativeChoice", "WrongKind", "InvalidToken"] {
        let p = property(&context, name, &property_root, &enum_type)?;
        relate(&mut owner, "InstanceProperties", &p)?;
    }
    let mut text = property(&context, "Text", &property_root, &string_type)?;
    text.with_property_value("IsValueRequired", true)?
        .with_property_value("DefaultValue", "Version")?;
    relate(&mut owner, "InstanceProperties", &text)?;
    relate(&mut owner, "InstanceProperties", &inherited)?;
    subject
        .with_property_value("AuthoredChoice", "Lineage")?
        .with_property_value("NativeChoice", MapEnumValue(MapString("Version".into())))?
        .with_property_value("WrongKind", MapInteger(42))?
        .with_property_value("InvalidToken", " version ")?
        .with_property_value("Text", "Version")?;
    relate(&mut subject, "DescribedBy", &owner)?;
    // Direct relationship authoring leaves the inherited default for the final pass.
    for _ in 0..2 {
        let errors = complete_loaded_values(&context)?;
        assert!(errors.is_empty(), "{errors:?}");
        for (name, token) in [
            ("InheritedChoice", "Version"),
            ("AuthoredChoice", "Lineage"),
            ("NativeChoice", "Version"),
            ("InvalidToken", " version "),
        ] {
            assert_eq!(
                subject.property_value(name)?,
                Some(BaseValue::EnumValue(MapEnumValue(MapString(token.into()))))
            );
        }
        assert_eq!(
            subject.property_value("Text")?,
            Some(BaseValue::StringValue(MapString("Version".into())))
        );
        assert_eq!(
            subject.property_value("WrongKind")?,
            Some(BaseValue::IntegerValue(MapInteger(42)))
        );
        assert_eq!(
            base.property_value("DefaultValue")?,
            Some(BaseValue::EnumValue(MapEnumValue(MapString("Version".into()))))
        );
        assert_eq!(inherited.property_value("DefaultValue")?, None);
        assert_eq!(
            text.property_value("DefaultValue")?,
            Some(BaseValue::StringValue(MapString("Version".into())))
        );
    }
    // A later creation receives the correctly typed default without loader conversion.
    let mut later = node(&context, "later", "Later")?;
    relate(&mut later, "DescribedBy", &owner)?;
    later.populate_defaults()?;
    assert_eq!(
        later.property_value("InheritedChoice")?,
        Some(BaseValue::EnumValue(MapEnumValue(MapString("Version".into()))))
    );
    Ok(())
}

#[test]
fn unresolved_value_type_is_a_completion_error_with_source_provenance() -> Result<(), HolonError> {
    let context = context();
    node(&context, "EnumValueType.ValueType", "Enum")?;
    let property_root = node(&context, "PropertyType.TypeDescriptor", "Property")?;
    let mut p = node(&context, "Broken.PropertyType", "Broken")?;
    relate(&mut p, "Extends", &property_root)?;
    p.with_property_value("DefaultValue", "Version")?;
    let errors = complete_loaded_values(&context)?;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].source_loader_key, Some(MapString("Broken.PropertyType".into())));
    assert!(matches!(errors[0].error, HolonError::MissingRequiredRelationship { .. }));
    assert_eq!(
        p.property_value("DefaultValue")?,
        Some(BaseValue::StringValue(MapString("Version".into())))
    );
    Ok(())
}

#[test]
fn materialization_continues_when_an_independent_property_lacks_a_descriptor(
) -> Result<(), HolonError> {
    let context = context();
    let enum_root = node(&context, "EnumValueType.ValueType", "Enum")?;
    let property_root = node(&context, "PropertyType.TypeDescriptor", "Property")?;
    let choice = property(&context, "Choice", &property_root, &enum_root)?;
    let unresolved = node(&context, "Unresolved.PropertyType", "Unresolved")?;
    let mut owner = node(&context, "Owner.HolonType", "Owner")?;
    relate(&mut owner, "InstanceProperties", &choice)?;
    relate(&mut owner, "InstanceProperties", &unresolved)?;
    let mut subject = node(&context, "subject", "Subject")?;
    subject.with_property_value("Choice", "Version")?;
    subject.with_descriptor(owner.into())?;
    let errors = complete_loaded_values(&context)?;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(subject.property_value("Unresolved")?, None);
    assert_eq!(
        subject.property_value("Choice")?,
        Some(BaseValue::EnumValue(MapEnumValue(MapString("Version".into()))))
    );
    Ok(())
}

#[test]
fn final_pass_materializes_enum_defaults_copied_during_attachment() -> Result<(), HolonError> {
    let context = context();
    let enum_root = node(&context, "EnumValueType.ValueType", "Enum")?;
    let property_root = node(&context, "PropertyType.TypeDescriptor", "Property")?;
    let mut choice = property(&context, "Choice", &property_root, &enum_root)?;
    choice
        .with_property_value("IsValueRequired", true)?
        .with_property_value("DefaultValue", "Version")?;
    let mut owner = node(&context, "Owner.HolonType", "Owner")?;
    relate(&mut owner, "InstanceProperties", &choice)?;
    let mut subject = node(&context, "subject", "Subject")?;
    subject.with_descriptor(owner.into())?;
    assert_eq!(
        subject.property_value("Choice")?,
        Some(BaseValue::StringValue(MapString("Version".into())))
    );
    let errors = complete_loaded_values(&context)?;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        choice.property_value("DefaultValue")?,
        Some(BaseValue::EnumValue(MapEnumValue(MapString("Version".into()))))
    );
    assert_eq!(subject.property_value("Choice")?, choice.property_value("DefaultValue")?);
    Ok(())
}

#[test]
fn final_pass_leaves_undescribed_holons_untouched() -> Result<(), HolonError> {
    let context = context();
    node(&context, "EnumValueType.ValueType", "Enum")?;
    node(&context, "PropertyType.TypeDescriptor", "Property")?;
    let mut subject = node(&context, "undescribed", "Subject")?;
    subject.with_property_value("Authored", "Version")?;
    let before = subject.into_model()?;
    let errors = complete_loaded_values(&context)?;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(subject.into_model()?, before);
    Ok(())
}

#[test]
fn arrays_complete_enum_defaults_and_preserve_bytes_scalar_boundaries() -> Result<(), HolonError> {
    let context = context();
    let property_root = node(&context, "PropertyType.TypeDescriptor", "PropertyType")?;
    let enum_type = node(&context, "EnumValueType.ValueType", "Renamed enum family")?;
    let array_root = node(&context, "ValueArrayValueType.ValueType", "Renamed array family")?;
    let bytes_type = node(&context, "BytesValueType.ValueType", "Bytes")?;
    let mut enum_array = node(&context, "Tokens.ValueArrayType", "Tokens")?;
    relate(&mut enum_array, "Extends", &array_root)?;
    relate(&mut enum_array, "ElementValueType", &enum_type)?;
    let mut choice = property(&context, "Choices", &property_root, &enum_array)?;
    choice.with_property_value("IsValueRequired", true)?.with_property_value(
        "DefaultValue",
        ValueArray::String(vec!["Version".into(), " unknown ".into()]),
    )?;
    let digest = property(&context, "Digest", &property_root, &bytes_type)?;
    let mut owner = node(&context, "Owner.HolonType", "Owner")?;
    relate(&mut owner, "InstanceProperties", &choice)?;
    relate(&mut owner, "InstanceProperties", &digest)?;
    let mut subject = node(&context, "subject", "Subject")?;
    subject
        .with_property_value("Digest", ValueArray::Integer(vec![MapInteger(0), MapInteger(255)]))?;
    subject.with_descriptor(owner.into())?;
    for _ in 0..2 {
        assert!(complete_loaded_values(&context)?.is_empty());
        assert_eq!(
            subject.property_value("Choices")?,
            Some(BaseValue::ArrayValue(ValueArray::Enum(vec![
                MapEnumValue("Version".into()),
                MapEnumValue(" unknown ".into())
            ])))
        );
        assert_eq!(subject.property_value("Choices")?, choice.property_value("DefaultValue")?);
        assert_eq!(
            subject.property_value("Digest")?,
            Some(BaseValue::BytesValue(MapBytes(vec![0, 255])))
        );
    }
    Ok(())
}

#[test]
fn completion_only_retypes_values_belonging_to_imported_sources() -> Result<(), HolonError> {
    let context = context();
    let property_root = node(&context, "PropertyType.TypeDescriptor", "PropertyType")?;
    let enum_type = node(&context, "EnumValueType.ValueType", "EnumValueType")?;
    let array_root = node(&context, "ValueArrayValueType.ValueType", "ValueArrayValueType")?;
    let mut array = node(&context, "Tokens.ValueArrayType", "Tokens")?;
    relate(&mut array, "Extends", &array_root)?;
    relate(&mut array, "ElementValueType", &enum_type)?;
    let choice = property(&context, "Choices", &property_root, &array)?;
    let mut owner = node(&context, "Owner.HolonType", "Owner")?;
    relate(&mut owner, "InstanceProperties", &choice)?;
    let mut imported = node(&context, "imported", "Imported")?;
    let mut ordinary = node(&context, "ordinary", "Ordinary")?;
    for subject in [&mut imported, &mut ordinary] {
        relate(subject, "DescribedBy", &owner)?;
        subject.with_property_value("Choices", ValueArray::String(vec!["Version".into()]))?;
    }
    let errors = super::complete_loaded_values(&context, &[(imported.clone(), "imported".into())])?;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        imported.property_value("Choices")?,
        Some(BaseValue::ArrayValue(ValueArray::Enum(vec![MapEnumValue("Version".into())])))
    );
    assert_eq!(
        ordinary.property_value("Choices")?,
        Some(BaseValue::ArrayValue(ValueArray::String(vec!["Version".into()])))
    );
    Ok(())
}
