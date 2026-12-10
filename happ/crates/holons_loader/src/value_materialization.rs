use std::sync::Arc;

use holons_prelude::prelude::*;

use crate::errors::ErrorWithContext;

/// Runs the loader's final default-population and value-materialization pass before Commit.
/// Early descriptor attachment may already have populated some values. Normalize all
/// imported local defaults before attempting further population, then materialize imported
/// property values, including tokens copied by early attempts, so nursery order cannot
/// affect native kinds. The mapper's source list bounds every conversion.
pub(crate) fn complete_loaded_values(
    context: &Arc<TransactionContext>,
    staged_sources: &[(StagedReference, MapString)],
) -> Result<Vec<ErrorWithContext>, HolonError> {
    if staged_sources.is_empty() {
        return Ok(Vec::new());
    }
    let materializer = match ValueMaterializer::resolve(context) {
        Ok(materializer) => materializer,
        Err(error) => return Ok(vec![ErrorWithContext { error, source_loader_key: None }]),
    };
    let mut errors = Vec::new();
    for (holon, key) in staged_sources {
        if let Err(error) = materializer.materialize_default(&mut holon.clone()) {
            errors.push(ErrorWithContext { error, source_loader_key: Some(key.clone()) });
        }
    }
    if !errors.is_empty() {
        return Ok(errors);
    }
    for (holon, key) in staged_sources {
        let mut holon = holon.clone();
        let result = holon
            .populate_defaults()
            .and_then(|()| materializer.materialize_properties(&mut holon));
        if let Err(error) = result {
            errors.push(ErrorWithContext { error, source_loader_key: Some(key.clone()) });
        }
    }
    Ok(errors)
}

/// Completes source-shaped property values after relationship resolution.
/// Holds only transaction-bound anchors; materialization changes values, never their lineage.
struct ValueMaterializer {
    property_family: HolonReference,
    default_property: PropertyDescriptor,
}

impl ValueMaterializer {
    /// Resolves the canonical property-family anchor once for the completion pass.
    fn resolve(context: &Arc<TransactionContext>) -> Result<Self, HolonError> {
        Ok(Self {
            property_family: resolve_core_descriptor(context, "PropertyType.TypeDescriptor")?,
            default_property: PropertyDescriptor::from_holon(resolve_core_descriptor(
                context,
                "DefaultValue.PropertyType",
            )?),
        })
    }

    /// DefaultValue is AnyBaseValue: its native representation is selected by the
    /// owning property descriptor, not by DefaultValue.PropertyType's value type.
    /// Only local defaults are rewritten, preserving inheritance and authored absence.
    fn materialize_default(&self, holon: &mut StagedReference) -> Result<(), HolonError> {
        let Some(value) = holon.property_value(CorePropertyTypeName::DefaultValue)? else {
            return Ok(());
        };
        let reference = HolonReference::from(holon.clone());
        if equals_or_extends(&reference, &self.property_family)? {
            if let Some(completed) =
                Self::complete_value(value, &self.default_property, &reference)?
            {
                holon.with_property_value(CorePropertyTypeName::DefaultValue, completed)?;
            }
        }
        Ok(())
    }

    /// Completes populated source values under each property's contextual value type.
    /// Invalid enum spelling remains intact for ordinary membership validation.
    fn materialize_properties(&self, holon: &mut StagedReference) -> Result<(), HolonError> {
        let descriptor = match holon.holon_descriptor() {
            Ok(descriptor) => descriptor,
            // Undescribed holons have no contract to select native representations;
            // Commit reports the missing descriptor.
            Err(HolonError::MissingDescribedBy { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        for property in ComputedEffectiveSchema::resolve(descriptor.holon())?.instance_properties()
        {
            let name = property.property_name()?;
            if let Some(value) = holon.property_value(&name)? {
                if let Some(completed) =
                    Self::complete_value(value, &property, &HolonReference::from(holon.clone()))?
                {
                    holon.with_property_value(name, completed)?;
                }
            }
        }
        Ok(())
    }

    /// Converts source representations only where the selected descriptor requires them.
    /// Unknown enum spellings are retained for ordinary Commit conformance findings.
    fn complete_value(
        value: BaseValue,
        property: &PropertyDescriptor,
        holder: &HolonReference,
    ) -> Result<Option<BaseValue>, HolonError> {
        // Native scalar and typed array values need no source conversion. Commit owns
        // their conformance; avoid acquiring descriptors just to leave them unchanged.
        if !matches!(
            &value,
            BaseValue::StringValue(_)
                | BaseValue::ArrayValue(ValueArray::String(_) | ValueArray::Integer(_))
        ) {
            return Ok(None);
        }
        let descriptor = property.contextual_value_type(holder)?.value_descriptor();
        match (value, descriptor.value_kind()?) {
            (
                BaseValue::StringValue(token),
                ValueDescriptorKind::BaseValue(BaseValueKind::Enum),
            ) => Ok(Some(BaseValue::EnumValue(MapEnumValue(token)))),
            (
                BaseValue::ArrayValue(ValueArray::String(tokens)),
                ValueDescriptorKind::ValueArray,
            ) => {
                let element = ValueArrayDescriptor::from_holon(descriptor.holon().clone())
                    .element_value_type()?;
                if element.value_kind()? == ValueDescriptorKind::BaseValue(BaseValueKind::Enum) {
                    Ok(Some(BaseValue::ArrayValue(ValueArray::Enum(
                        tokens.into_iter().map(MapEnumValue).collect(),
                    ))))
                } else {
                    Ok(None)
                }
            }
            (
                BaseValue::ArrayValue(ValueArray::Integer(values)),
                ValueDescriptorKind::BaseValue(BaseValueKind::Bytes),
            ) => {
                let bytes = values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        u8::try_from(value.0).map_err(|_| {
                            HolonError::InvalidParameter(format!(
                                "Bytes scalar element {index} must be in 0..255"
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Some(BaseValue::BytesValue(MapBytes(bytes))))
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests;
