//! Graph construction helpers for the Holons Loader Client.
//!
//! This module is responsible for transforming parsed JSON loader records
//! into in-memory transient holons that match the loader schema graph:
//!
//! - `HolonLoadSet`
//! - `HolonLoaderBundle`
//! - `LoaderHolon`
//! - `LoaderRelationshipReference`
//! - `LoaderHolonReference`
//!
//! It exposes small, focused functions that the parsing layer can call after
//! validating and decoding the raw JSON into `RawLoaderHolon` structures.

use core_types::{loader_relationship_requires_key, LOADING_SPACE_CONTEXT};
use holons_prelude::prelude::*;
use serde::{de, Deserialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use base_types::{BaseValue, MapBoolean, MapInteger, MapString};
use holons_core::core_shared_objects::transactions::TransactionContext;

/// Raw JSON representation of the `"meta"` block from a loader import file.
///
/// This struct captures any explicit bundle key override as well as additional
/// metadata that should be attached as properties on the `HolonLoaderBundle`
/// (e.g., filename, notes, generator info).
#[derive(Debug, Deserialize)]
pub struct RawLoaderMeta {
    /// Optional explicit bundle key override supplied by the JSON.
    pub bundle_key: Option<String>,

    /// Additional metadata fields (e.g., filename, notes, generator details).
    ///
    /// These are flattened onto the top-level `"meta"` object and later
    /// projected into properties on the bundle holon.
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// Raw JSON representation of a single loader holon record.
///
/// This struct matches the shape of entries in the `"holons"` array of a
/// loader import file, as defined by the Holon Loader JSON Schema.
#[derive(Debug, Deserialize)]
pub struct RawLoaderHolon {
    /// Loader holon key used as `LoaderHolon.key`.
    pub key: String,

    /// Domain properties for this holon instance.
    ///
    /// These are later projected onto real holons by the loader mapper.
    #[serde(default)]
    pub properties: HashMap<String, serde_json::Value>,

    /// Optional type descriptor key, e.g., `"Book.HolonType"`.
    ///
    /// When present, the builder will create a `LoaderRelationshipReference`
    /// of type `DescribedBy` that targets this type descriptor.
    #[serde(default)]
    pub r#type: Option<String>,

    /// Relationships for this holon instance.
    ///
    /// The `name` is the relationship type name (`type_name`), and
    /// `targets` carry unresolved endpoint identities. Directionality (declared vs
    /// inverse) is resolved by the guest from relationship type definitions.
    #[serde(default)]
    pub relationships: Vec<RawRelationshipEndpoints>,
}

/// Shared endpoints shape for relationships in the JSON.
///
/// This mirrors the structure used in the loader schema:
/// ```json
/// { "name": "AuthoredBy", "target": ["Person:Alice", "Person:Bob"] }
/// ```
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRelationshipEndpoints {
    /// The loader relationship name (declared or inverse).
    pub name: String,

    /// Ordered list of authored relationship targets.
    #[serde(rename = "target", deserialize_with = "deserialize_targets")]
    pub targets: Vec<LoaderTarget>,
}

/// Unresolved target carried from import JSON into the transient loader graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoaderTarget {
    Key(String),
    LoadingSpace,
}

/// Internal unified representation of a loader relationship.
///
/// The parser converts `RawLoaderHolon.relationships` into this neutral shape
/// so that the builder logic can operate over a single collection. Direction
/// is resolved by the guest from relationship type definitions.
pub struct RawRelationshipSpec {
    /// Relationship name, as declared in the JSON.
    pub name: String,

    /// Ordered list of unresolved targets.
    pub targets: Vec<LoaderTarget>,
}

/// Create a `HolonLoaderBundle` holon for a single import file and attach it
/// to the provided `HolonLoadSet` via the `Contains` relationship.
///
/// Responsibilities:
/// - Determine the bundle key (from `RawLoaderMeta.bundle_key` or import path).
/// - Create a new transient `HolonLoaderBundle`.
/// - Populate bundle metadata properties (including `Filename`).
/// - Attach the bundle to the `HolonLoadSet` with `Contains`.
pub fn create_loader_bundle_for_file(
    context: &Arc<TransactionContext>,
    load_set_ref: &HolonReference,
    import_file_path: &Path,
    raw_meta: &Option<RawLoaderMeta>,
) -> Result<HolonReference, HolonError> {
    // Determine the bundle key (explicit override takes precedence).
    let bundle_key = derive_bundle_key(import_file_path, raw_meta);
    let mut bundle = context.mutation().new_holon(Some(MapString(bundle_key)))?;

    // Apply any metadata properties from the JSON meta block.
    if let Some(meta) = raw_meta {
        // Bundle metadata is opaque; authored domain properties use typed literals below.
        let metadata = meta
            .extra
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    match value {
                        Value::Array(_) | Value::Object(_) | Value::Null => {
                            Value::String(value.to_string())
                        }
                        other => other.clone(),
                    },
                )
            })
            .collect();
        apply_json_properties(&mut bundle, &metadata)?;
    }

    // Always stamp the canonical Filename property with the provided file path.
    let filename_value = path_to_string(import_file_path);
    bundle.with_property_value(
        CorePropertyTypeName::Filename,
        BaseValue::StringValue(MapString(filename_value)),
    )?;

    // Attach bundle to the HolonLoadSet via Contains.
    let bundle_reference = HolonReference::Transient(bundle);
    let mut load_set = load_set_ref.clone();
    load_set
        .add_related_holons(CoreRelationshipTypeName::Contains, vec![bundle_reference.clone()])?;

    Ok(bundle_reference)
}

/// Create a `LoaderHolon` for a single `RawLoaderHolon`, set its properties
/// (including `start_utf8_byte_offset`), and attach it to the bundle via
/// the `BundleMembers` relationship.
///
/// Responsibilities:
/// - Create a new transient `LoaderHolon` with the given key.
/// - Copy all domain `properties` from the raw record.
/// - Set the `StartUtf8ByteOffset` property from the provided offset.
/// - Attach the loader holon to its `HolonLoaderBundle`.
pub fn create_loader_holon_from_raw(
    context: &Arc<TransactionContext>,
    bundle_ref: &HolonReference,
    raw_holon: &RawLoaderHolon,
    start_utf8_byte_offset: i64,
) -> Result<HolonReference, HolonError> {
    // Ensure we have a key to attach relationships/properties to.
    if raw_holon.key.trim().is_empty() {
        return Err(HolonError::InvalidParameter("LoaderHolon key cannot be empty".into()));
    }

    let mut loader_holon = context.mutation().new_holon(Some(MapString(raw_holon.key.clone())))?;

    // Copy user-defined properties.
    apply_json_properties(&mut loader_holon, &raw_holon.properties)?;

    // Stamp the loader-only byte offset provenance property.
    loader_holon.with_property_value(
        CorePropertyTypeName::StartUtf8ByteOffset,
        start_utf8_byte_offset.to_base_value(),
    )?;

    let loader_ref = HolonReference::Transient(loader_holon.clone());

    // Attach the loader holon to its bundle via BundleMembers.
    let mut bundle = bundle_ref.clone();
    bundle.add_related_holons(CoreRelationshipTypeName::BundleMembers, vec![loader_ref.clone()])?;

    Ok(loader_ref)
}

/// Convert the relationships array from a `RawLoaderHolon` into a unified
/// list of `RawRelationshipSpec` values.
///
/// This allows the rest of the builder logic to operate over a single
/// collection regardless of how the JSON was produced. Directionality
/// is resolved later by the guest from relationship type definitions.
pub fn collect_relationship_specs_for_loader_holon(
    raw_holon: &RawLoaderHolon,
) -> Vec<RawRelationshipSpec> {
    raw_holon
        .relationships
        .iter()
        .map(|rel| RawRelationshipSpec { name: rel.name.clone(), targets: rel.targets.clone() })
        .collect()
}

/// Create `LoaderRelationshipReference` holons and their endpoint
/// `LoaderHolonReference` holons for all specified relationships.
///
/// For each `RawRelationshipSpec`:
/// - Create a `LoaderRelationshipReference` and set:
///   - `relationship_name`
/// - Create a `LoaderHolonReference` for the source holon key.
/// - Create one `LoaderHolonReference` per target holon key (in order).
/// - Wire relationships:
///   - `HasRelationshipReference` (LoaderHolon → LRR)
///   - `ReferenceSource` (LRR → source endpoint)
///   - `ReferenceTarget` (LRR → target endpoints*)
pub fn attach_relationships_for_loader_holon(
    context: &Arc<TransactionContext>,
    loader_holon_ref: &HolonReference,
    source_holon_key: &str,
    relationship_specs: &[RawRelationshipSpec],
) -> Result<(), HolonError> {
    if relationship_specs.is_empty() {
        return Ok(());
    }

    let mut loader_holon = loader_holon_ref.clone();
    for spec in relationship_specs {
        if spec.targets.is_empty() {
            return Err(HolonError::InvalidParameter(format!(
                "Relationship '{}' for loader holon '{}' must specify at least one target",
                spec.name, source_holon_key
            )));
        }

        create_relationship_reference(
            context,
            &mut loader_holon,
            source_holon_key,
            &spec.name,
            &spec.targets,
        )?;
    }

    Ok(())
}

/// Create a `LoaderRelationshipReference` of type `DescribedBy` for the
/// given loader holon and attach it correctly if a `type` is specified.
///
/// Behavior:
/// - If `type_descriptor_key` is non-empty:
///   - Create `LoaderRelationshipReference` with `relationship_name = "DescribedBy"`.
///   - Create source and target `LoaderHolonReference`s with the appropriate
///     `holon_key` values.
///   - Wire them using:
///       - `HasRelationshipReference`
///       - `ReferenceSource`
///       - `ReferenceTarget`
/// - If `type_descriptor_key` is empty, this function is a no-op.
pub fn attach_described_by_relationship(
    context: &Arc<TransactionContext>,
    loader_holon_ref: &HolonReference,
    holon_key: &str,
    type_descriptor_key: &str,
) -> Result<(), HolonError> {
    if type_descriptor_key.trim().is_empty() {
        return Ok(());
    }

    let mut loader_holon = loader_holon_ref.clone();
    let targets = [LoaderTarget::Key(type_descriptor_key.to_string())];
    let described_by_name = CoreRelationshipTypeName::DescribedBy.as_relationship_name();
    let described_by_string = described_by_name.to_string();
    create_relationship_reference(
        context,
        &mut loader_holon,
        holon_key,
        described_by_string.as_str(),
        &targets,
    )
}

/// Derive the bundle key for an import file, honoring explicit overrides when present.
///
/// The default includes every normal path component rather than only the
/// basename. A ContentSet can legitimately contain several `schema.json`
/// files from separate packages, and loader bundle identity must not collapse
/// those inputs.
fn derive_bundle_key(import_file_path: &Path, raw_meta: &Option<RawLoaderMeta>) -> String {
    if let Some(meta) = raw_meta {
        if let Some(bundle_key) = meta.bundle_key.as_ref() {
            let trimmed = bundle_key.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }

    let path_identity = import_file_path
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(component) => component.to_str(),
            _ => None,
        })
        .map(normalize_bundle_key_component)
        .collect::<Vec<_>>()
        .join("__");
    let path_identity =
        if path_identity.is_empty() { "ImportFile".to_string() } else { path_identity };

    format!("Bundle.{path_identity}")
}

fn normalize_bundle_key_component(component: &str) -> String {
    component
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// Convert a `Path` to an owned UTF-8 string suitable for holon properties.
fn path_to_string(import_file_path: &Path) -> String {
    import_file_path
        .to_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| import_file_path.display().to_string())
}

/// Apply a JSON property map onto a transient holon by converting each value into a `BaseValue`.
fn apply_json_properties(
    target: &mut TransientReference,
    properties: &HashMap<String, Value>,
) -> Result<(), HolonError> {
    if properties.is_empty() {
        return Ok(());
    }

    for (name, value) in properties {
        let base_value = json_value_to_base_value(name, value)?;
        target.with_property_value(name.as_str(), base_value)?;
    }

    Ok(())
}

// We could add impl ToBaseValue for serde_json::Value, but that seems too broad for now.
/// Convert a `serde_json::Value` into a `BaseValue` understood by the holon layer.
fn json_value_to_base_value(property_name: &str, value: &Value) -> Result<BaseValue, HolonError> {
    match value {
        Value::String(s) => Ok(BaseValue::StringValue(MapString(s.clone()))),
        Value::Bool(b) => Ok(BaseValue::BooleanValue(MapBoolean(*b))),
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                Ok(BaseValue::IntegerValue(MapInteger(i)))
            } else if let Some(u) = num.as_u64() {
                if u <= i64::MAX as u64 {
                    Ok(BaseValue::IntegerValue(MapInteger(u as i64)))
                } else {
                    Err(HolonError::InvalidParameter(format!(
                        "Property '{}' value '{}' exceeds supported integer range",
                        property_name, value
                    )))
                }
            } else {
                Err(HolonError::InvalidParameter(format!(
                    "Property '{}' numeric value '{}' must be an integer",
                    property_name, value
                )))
            }
        }
        Value::Array(values) => source_array(property_name, values).map(BaseValue::ArrayValue),
        Value::Object(object) if object.len() == 1 => {
            if let Some(Value::String(token)) = object.get("EnumValue") {
                return Ok(BaseValue::EnumValue(base_types::MapEnumValue(token.clone().into())));
            }
            if let Some(Value::Array(values)) = object.get("BytesValue") {
                let bytes = values.iter().enumerate().map(|(index, value)| {
                    value.as_u64().and_then(|n| u8::try_from(n).ok()).ok_or_else(||
                        HolonError::InvalidParameter(format!("Property '{property_name}', byte {index} must be an integer in 0..255")))
                }).collect::<Result<Vec<_>, _>>()?;
                return Ok(BaseValue::BytesValue(base_types::MapBytes(bytes)));
            }
            Err(HolonError::InvalidParameter(format!(
                "Property '{property_name}' requires an EnumValue string or BytesValue byte list"
            )))
        }
        Value::Object(_) | Value::Null => Err(HolonError::InvalidParameter(format!(
            "Property '{property_name}' requires a scalar or a populated homogeneous array"
        ))),
    }
}

/// Constructs one typed array from explicitly typed scalar literals, preserving order and duplicates.
/// Every element must have the same native kind; descriptors never choose its representation.
fn source_array(property: &str, values: &[Value]) -> Result<base_types::ValueArray, HolonError> {
    use base_types::ValueArray;
    let invalid =
        |detail: String| HolonError::InvalidParameter(format!("Property '{property}': {detail}"));
    if values.len() > base_types::MAX_VALUE_ARRAY_ITEMS {
        return Err(invalid("array exceeds native collection limit".into()));
    }
    if values.is_empty() {
        return Err(invalid(
            "array assignments must be non-empty; omit the property when it has no values".into(),
        ));
    }
    let scalars = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let location = format!("{property}[{index}]");
            if value.is_array() {
                return Err(invalid(format!(
                    "array element {index} is a nested list; use a BytesValue scalar for bytes"
                )));
            }
            json_value_to_base_value(&location, value)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let kind = std::mem::discriminant(&scalars[0]);
    if let Some(index) = scalars.iter().position(|v| std::mem::discriminant(v) != kind) {
        return Err(invalid(format!("array element {index} has a different native scalar kind")));
    }
    macro_rules! array {
        ($scalar:ident, $array:ident) => {
            ValueArray::$array(
                scalars
                    .into_iter()
                    .map(|value| match value {
                        BaseValue::$scalar(value) => value,
                        _ => unreachable!("all scalar kinds were checked above"),
                    })
                    .collect(),
            )
        };
    }
    Ok(match &scalars[0] {
        BaseValue::StringValue(_) => array!(StringValue, String),
        BaseValue::BooleanValue(_) => array!(BooleanValue, Boolean),
        BaseValue::IntegerValue(_) => array!(IntegerValue, Integer),
        BaseValue::EnumValue(_) => array!(EnumValue, Enum),
        BaseValue::BytesValue(_) => array!(BytesValue, Bytes),
        BaseValue::ArrayValue(_) => unreachable!("nested source lists were rejected above"),
    })
}

/// Normalize a supported local reference string into a canonical holon key.
/// Currently `#key` and `key` are supported local-key forms; `id:` remains unsupported.
pub fn normalize_ref_key(raw: &str) -> Result<String, HolonError> {
    if raw.starts_with("id:") {
        return Err(HolonError::InvalidParameter(
            "id:<HolonId> references are not supported yet".into(),
        ));
    }

    if let Some(stripped) = raw.strip_prefix('#') {
        Ok(stripped.to_string())
    } else {
        Ok(raw.to_string())
    }
}

/// Reads a scalar or a list of explicit contextual targets and local keys.
fn deserialize_targets<'de, D>(deserializer: D) -> Result<Vec<LoaderTarget>, D::Error>
where
    D: de::Deserializer<'de>,
{
    let value: Value = Deserialize::deserialize(deserializer)?;

    fn parse_key(key: &str) -> Result<LoaderTarget, String> {
        let key = normalize_ref_key(key).map_err(|error| error.to_string())?;
        if key.trim().is_empty() {
            return Err("empty target key".into());
        }
        Ok(LoaderTarget::Key(key))
    }

    fn convert_target(val: Value) -> Result<LoaderTarget, String> {
        match val {
            Value::String(key) => parse_key(&key),
            Value::Object(map) if map.len() == 1 => {
                if let Some(key) = map.get("$ref").and_then(Value::as_str) {
                    parse_key(key)
                } else if map.get("$context").and_then(Value::as_str) == Some(LOADING_SPACE_CONTEXT)
                {
                    Ok(LoaderTarget::LoadingSpace)
                } else {
                    Err(format!("invalid keyed or contextual target: {map:?}"))
                }
            }
            other => Err(format!("expected exactly one target identity: {other}")),
        }
    }

    match value {
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(convert_target(item).map_err(de::Error::custom)?);
            }
            Ok(out)
        }
        other => Ok(vec![convert_target(other).map_err(de::Error::custom)?]),
    }
}

/// Create the loader relationship + endpoint holons and wire them into the graph.
fn create_relationship_reference(
    context: &Arc<TransactionContext>,
    loader_holon_ref: &mut HolonReference,
    source_holon_key: &str,
    relationship_name: &str,
    targets: &[LoaderTarget],
) -> Result<(), HolonError> {
    if source_holon_key.trim().is_empty() {
        return Err(HolonError::InvalidParameter(
            "Relationship source holon key cannot be empty".into(),
        ));
    }

    if targets.is_empty() {
        return Err(HolonError::InvalidParameter(format!(
            "Relationship '{}' for loader holon '{}' requires at least one target",
            relationship_name, source_holon_key
        )));
    }

    // Relationship container holon.
    let relationship_key =
        format!("LoaderRelationshipReference.{}.{}", source_holon_key, relationship_name);
    let mut relationship_reference =
        context.mutation().new_holon(Some(MapString(relationship_key)))?;

    relationship_reference.with_property_value(
        CorePropertyTypeName::RelationshipName,
        BaseValue::StringValue(MapString(relationship_name.to_string())),
    )?;

    // Source endpoint reference.
    let source_ref_key = format!("LoaderHolonReference.Source.{}", source_holon_key);
    let mut source_reference = context.mutation().new_holon(Some(MapString(source_ref_key)))?;
    source_reference.with_property_value(
        CorePropertyTypeName::HolonKey,
        BaseValue::StringValue(MapString(source_holon_key.to_string())),
    )?;

    // The wrapper key identifies the import occurrence. Its identity property
    // carries either the opaque key or the explicit context.
    let mut target_references = Vec::with_capacity(targets.len());
    for (index, target) in targets.iter().enumerate() {
        let (property, identity) = match target {
            LoaderTarget::Key(key) if !key.trim().is_empty() => {
                (CorePropertyTypeName::HolonKey, key.as_str())
            }
            LoaderTarget::Key(_) => return Err(HolonError::EmptyField("target key".into())),
            LoaderTarget::LoadingSpace if loader_relationship_requires_key(relationship_name) => {
                return Err(HolonError::InvalidRelationship(
                    relationship_name.into(),
                    "expected a keyed target".into(),
                ));
            }
            LoaderTarget::LoadingSpace => {
                (CorePropertyTypeName::LoaderReferenceContext, LOADING_SPACE_CONTEXT)
            }
        };
        let wrapper_key = format!("LoaderHolonReference.Target{}.{}", index + 1, identity);
        let mut reference = context.mutation().new_holon(Some(wrapper_key.into()))?;
        reference.with_property_value(property, identity)?;
        target_references.push(HolonReference::Transient(reference));
    }

    // Wire endpoints to the relationship reference.
    relationship_reference.add_related_holons(
        CoreRelationshipTypeName::ReferenceSource,
        vec![HolonReference::Transient(source_reference)],
    )?;
    relationship_reference
        .add_related_holons(CoreRelationshipTypeName::ReferenceTarget, target_references)?;

    // Attach the relationship reference to the loader holon.
    loader_holon_ref.add_related_holons(
        CoreRelationshipTypeName::HasRelationshipReference,
        vec![HolonReference::Transient(relationship_reference)],
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::{fs, path::PathBuf};

    #[test]
    fn default_bundle_keys_distinguish_same_basename_in_different_packages() {
        let metadata = None;

        assert_eq!(
            derive_bundle_key(Path::new("imports/validation/schema.json"), &metadata),
            "Bundle.imports__validation__schema.json"
        );
        assert_eq!(
            derive_bundle_key(Path::new("imports/query/schema.json"), &metadata),
            "Bundle.imports__query__schema.json"
        );
    }

    #[test]
    fn explicit_bundle_key_still_overrides_path_identity() {
        let metadata = Some(RawLoaderMeta {
            bundle_key: Some("Bundle.Custom".to_string()),
            extra: HashMap::new(),
        });

        assert_eq!(
            derive_bundle_key(Path::new("imports/query/schema.json"), &metadata),
            "Bundle.Custom"
        );
    }

    #[derive(Debug, Deserialize)]
    struct TargetWrapper {
        #[serde(deserialize_with = "deserialize_targets")]
        target: Vec<LoaderTarget>,
    }

    fn parse_targets(
        target_json: serde_json::Value,
    ) -> Result<Vec<LoaderTarget>, serde_json::Error> {
        serde_json::from_value::<TargetWrapper>(json!({ "target": target_json }))
            .map(|parsed| parsed.target)
    }

    #[derive(Debug)]
    struct SchemaExportIndex {
        descriptor_keys: BTreeSet<String>,
        type_names: BTreeSet<String>,
    }

    fn load_core_schema_export_index() -> SchemaExportIndex {
        let core_schema_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("generated")
            .join("json-imports");
        let core_schema_dir = core_schema_dir.join("core");

        let mut schema_paths = fs::read_dir(&core_schema_dir)
            .unwrap_or_else(|error| {
                panic!("failed to read core schema dir {}: {error}", core_schema_dir.display())
            })
            .map(|entry| {
                entry
                    .unwrap_or_else(|error| panic!("failed to read core schema dir entry: {error}"))
                    .path()
            })
            .filter(|path| {
                path.extension().and_then(|extension| extension.to_str()) == Some("json")
            })
            .collect::<Vec<_>>();
        schema_paths.sort();

        let mut descriptor_keys = BTreeSet::new();
        let mut type_names = BTreeSet::new();

        for schema_path in schema_paths {
            let raw_contents = fs::read_to_string(&schema_path).unwrap_or_else(|error| {
                panic!("failed to read core schema export {}: {error}", schema_path.display())
            });
            let document: serde_json::Value =
                serde_json::from_str(&raw_contents).unwrap_or_else(|error| {
                    panic!("failed to parse core schema export {}: {error}", schema_path.display())
                });

            let holons =
                document.get("holons").and_then(|value| value.as_array()).unwrap_or_else(|| {
                    panic!("core schema export {} is missing holons[]", schema_path.display())
                });

            for holon in holons {
                if let Some(key) = holon.get("key").and_then(|value| value.as_str()) {
                    descriptor_keys.insert(key.to_string());
                }
                if let Some(type_name) = holon
                    .get("properties")
                    .and_then(|properties| properties.get("TypeName"))
                    .and_then(|value| value.as_str())
                {
                    type_names.insert(type_name.to_string());
                }
            }
        }

        SchemaExportIndex { descriptor_keys, type_names }
    }

    fn assert_type_names_exist(schema_index: &SchemaExportIndex, expected_names: &[String]) {
        let missing_names = expected_names
            .iter()
            .filter(|name| !schema_index.type_names.contains(*name))
            .cloned()
            .collect::<Vec<_>>();

        assert!(
            missing_names.is_empty(),
            "generated core schema is missing loader-used TypeName values: {missing_names:?}"
        );
    }

    fn assert_descriptor_keys_exist(schema_index: &SchemaExportIndex, expected_keys: &[&str]) {
        let missing_keys = expected_keys
            .iter()
            .filter(|key| !schema_index.descriptor_keys.contains(**key))
            .copied()
            .collect::<Vec<_>>();

        assert!(
            missing_keys.is_empty(),
            "core schema export is missing loader graph descriptor keys: {missing_keys:?}"
        );
    }

    #[test]
    fn loader_client_vocabulary_exists_in_core_schema_exports() {
        let schema_index = load_core_schema_export_index();

        let required_property_type_names = [
            CorePropertyTypeName::Filename,
            CorePropertyTypeName::HolonKey,
            CorePropertyTypeName::RelationshipName,
            CorePropertyTypeName::StartUtf8ByteOffset,
        ]
        .iter()
        .map(|name| name.as_property_name().to_string())
        .collect::<Vec<_>>();

        let required_relationship_type_names = [
            CoreRelationshipTypeName::BundleMembers,
            CoreRelationshipTypeName::Contains,
            CoreRelationshipTypeName::DescribedBy,
            CoreRelationshipTypeName::HasRelationshipReference,
            CoreRelationshipTypeName::ReferenceSource,
            CoreRelationshipTypeName::ReferenceTarget,
        ]
        .iter()
        .map(|name| name.as_relationship_name().to_string())
        .collect::<Vec<_>>();

        assert_type_names_exist(&schema_index, &required_property_type_names);
        assert_type_names_exist(&schema_index, &required_relationship_type_names);
        assert_descriptor_keys_exist(
            &schema_index,
            &[
                "HolonLoadSet.HolonType",
                "HolonLoaderBundle.HolonType",
                "LoaderHolon.HolonType",
                "LoaderRelationshipReference.HolonType",
                "LoaderHolonReference.HolonType",
            ],
        );
    }

    #[test]
    fn normalize_ref_key_leaves_bare_key_unchanged() {
        assert_eq!(normalize_ref_key("SomeType").unwrap(), "SomeType");
    }

    #[test]
    fn normalize_ref_key_strips_hash_prefix() {
        assert_eq!(normalize_ref_key("#SomeType").unwrap(), "SomeType");
    }

    #[test]
    fn normalize_ref_key_rejects_id_prefix() {
        let error = normalize_ref_key("id:abc").unwrap_err();
        assert!(
            matches!(error, HolonError::InvalidParameter(message) if message.contains("id:<HolonId> references are not supported yet"))
        );
    }

    #[test]
    fn deserialize_targets_accepts_bare_string_target() {
        assert_eq!(
            parse_targets(json!("SomeType")).unwrap(),
            vec![LoaderTarget::Key("SomeType".into())]
        );
    }

    #[test]
    fn deserialize_targets_treats_bare_and_hash_ref_objects_equivalently() {
        let bare_ref = parse_targets(json!({ "$ref": "SomeType" })).unwrap();
        let hash_ref = parse_targets(json!({ "$ref": "#SomeType" })).unwrap();

        assert_eq!(bare_ref, vec![LoaderTarget::Key("SomeType".into())]);
        assert_eq!(bare_ref, hash_ref);
    }

    #[test]
    fn deserialize_targets_normalizes_mixed_array_forms() {
        let normalized = parse_targets(json!([
            "SomeType",
            { "$ref": "OtherType" },
            { "$ref": "#ThirdType" }
        ]))
        .unwrap();

        assert_eq!(
            normalized,
            ["SomeType", "OtherType", "ThirdType"].map(|key| LoaderTarget::Key(key.into()))
        );
    }

    #[test]
    fn deserialize_loading_space_preserves_ordinary_key_and_list_occurrences() {
        assert_eq!(
            parse_targets(json!({"$context":"loading_space"})).unwrap(),
            [LoaderTarget::LoadingSpace]
        );
        assert_eq!(
            parse_targets(json!([
                {"$context":"loading_space"},
                {"$ref":"loading_space"},
                {"$context":"loading_space"},
            ]))
            .unwrap(),
            [
                LoaderTarget::LoadingSpace,
                LoaderTarget::Key("loading_space".into()),
                LoaderTarget::LoadingSpace
            ]
        );
    }

    #[test]
    fn contextual_targets_reject_mixed_missing_and_unrecognized_identity() {
        for malformed in [
            json!({}),
            json!({"$context":"somewhere"}),
            json!({"$context":null}),
            json!({"$context":"loading_space","$ref":"key"}),
            json!({"$context":"loading_space","id":"other"}),
        ] {
            assert!(parse_targets(malformed.clone()).is_err(), "{malformed}");
        }
        for forbidden in [
            json!({"key":{"$context":"loading_space"},"type":"Type"}),
            json!({"key":"Instance","type":{"$context":"loading_space"}}),
            json!({"key":"Instance","relationships":[{"name":{"$context":"loading_space"},"target":"Key"}]}),
        ] {
            assert!(serde_json::from_value::<RawLoaderHolon>(forbidden).is_err());
        }
    }

    #[test]
    fn deserialize_targets_rejects_id_ref_objects() {
        let error = parse_targets(json!({ "$ref": "id:abc" })).unwrap_err();
        assert!(error.to_string().contains("id:<HolonId> references are not supported yet"));
    }
}

#[cfg(test)]
mod array_literal_tests {
    use super::*;
    use base_types::{MapBytes, MapEnumValue, ValueArray};
    use serde_json::json;

    #[test]
    fn source_arrays_keep_native_kinds_and_scalar_byte_boundaries() {
        for (literal, expected) in [
            (
                json!(["Nursery", "LineageRegistry"]),
                ValueArray::String(vec!["Nursery".into(), "LineageRegistry".into()]),
            ),
            (json!([true, false]), ValueArray::Boolean(vec![MapBoolean(true), MapBoolean(false)])),
            (
                json!([i64::MIN, i64::MAX]),
                ValueArray::Integer(vec![MapInteger(i64::MIN), MapInteger(i64::MAX)]),
            ),
            (
                json!([{"BytesValue": [0, 255]}, {"BytesValue": []}]),
                ValueArray::Bytes(vec![MapBytes(vec![0, 255]), MapBytes(vec![])]),
            ),
            (json!([1, 2]), ValueArray::Integer(vec![MapInteger(1), MapInteger(2)])),
            (
                json!([{"EnumValue":"Version"}, {"EnumValue":" unknown "}]),
                ValueArray::Enum(vec![
                    MapEnumValue("Version".into()),
                    MapEnumValue(" unknown ".into()),
                ]),
            ),
        ] {
            assert_eq!(
                json_value_to_base_value("Foo", &literal).unwrap(),
                BaseValue::ArrayValue(expected)
            );
        }
    }

    #[test]
    fn unrepresentable_source_literals_are_explicit_errors() {
        for literal in [
            json!([]),
            json!([1, true]),
            json!([null]),
            json!([{}]),
            json!([[256]]),
            json!([[-1]]),
            json!([[[1]]]),
            json!([1.5]),
            json!([u64::MAX]),
            json!({"ArrayValue":{"Enum":["x"]}}),
            json!({"EnumValue": "Version", "extra": true}),
            json!({"EnumValue": 1}),
            json!({"BytesValue": "0xff"}),
            json!({"BytesValue": [256]}),
            json!({"BytesValue": [1.0]}),
            json!(["Version", {"EnumValue":"Version"}]),
            json!([{"BytesValue": []}, [1]]),
        ] {
            let error = json_value_to_base_value("Foo", &literal).unwrap_err();
            assert!(error.to_string().contains("Foo"), "{error}");
        }
        assert!(json_value_to_base_value("Foo", &json!([{"BytesValue":[256]}]))
            .unwrap_err()
            .to_string()
            .contains("Foo[0]\', byte 0"));
    }
}

#[cfg(test)]
mod explicit_scalar_tests {
    use super::*;
    use base_types::{MapBytes, MapEnumValue};
    use serde_json::json;

    #[test]
    fn explicit_scalar_kinds_need_no_descriptor_and_preserve_tokens() {
        assert_eq!(
            json_value_to_base_value("AnyName", &json!({"EnumValue":" unknown "})).unwrap(),
            BaseValue::EnumValue(MapEnumValue(" unknown ".into()))
        );
        assert_eq!(
            json_value_to_base_value("DefaultValue", &json!({"BytesValue":[]})).unwrap(),
            BaseValue::BytesValue(MapBytes(vec![]))
        );
        assert_eq!(
            json_value_to_base_value("TargetBinding", &json!("Version")).unwrap(),
            BaseValue::StringValue("Version".into())
        );
    }
}
