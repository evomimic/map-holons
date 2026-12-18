//! Tools for translating MAP loader JSON imports into TDL and loader JSON.
//!
//! This crate is the native tooling layer around the MAP schema corpus. It reads the
//! JSON import format used by the loader, projects those files into deterministic
//! loader facts, and renders TDL that can be compiled back into loader JSON.
//! The decompile path intentionally works over a corpus rather than isolated files
//! so schema dependencies and cross-file references can be resolved consistently.

use anyhow::{anyhow, Context, Result};
pub mod diagnostics;
/// Source-only editor services derived from TDL lowering and loader facts.
pub mod editor_service;
/// JSON-RPC/LSP transport for the source-only editor service.
pub mod lsp;
mod property_literals;
/// Read-only authored relationship graph for source tooling.
pub mod relationship_graph;
/// Static binding of authored keys within each Schema's dependency closure.
pub mod source_binding;
/// Compiler-owned source locations joined to canonical loader facts.
pub mod source_provenance;
/// TDL parser, checker, and compiler entry points.
pub mod tdl_compiler;

use core_types::{loader_relationship_requires_key, LOADING_SPACE_CONTEXT as LOADING_SPACE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

const INDENT: &str = "  ";

#[derive(Debug, Clone, Deserialize)]
struct ImportFile {
    #[serde(default)]
    meta: serde_json::Map<String, Value>,
    holons: Vec<HolonRecord>,
}

#[derive(Debug, Clone, Deserialize)]
struct HolonRecord {
    key: String,
    #[serde(rename = "type")]
    descriptor_type: String,
    #[serde(default)]
    properties: serde_json::Map<String, Value>,
    #[serde(default)]
    relationships: Vec<RelationshipRecord>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelationshipRecord {
    name: String,
    #[serde(deserialize_with = "deserialize_relationship_targets")]
    target: Vec<LoaderTarget>,
}

/// An authored relationship endpoint in the loader fact projection.
#[derive(Debug, Clone, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum LoaderTarget {
    Key(String),
    Context {
        #[serde(rename = "$context")]
        context: LoaderContext,
    },
}

/// Context available to an authored target during a load.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoaderContext {
    LoadingSpace,
}

impl LoaderTarget {
    fn loading_space() -> Self {
        Self::Context { context: LoaderContext::LoadingSpace }
    }

    /// The ordinary key, when this endpoint has a source-level identity.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::Context { .. } => None,
        }
    }

    fn canonical_json(&self) -> Value {
        match self {
            Self::Key(key) => serde_json::json!({"$ref": key}),
            Self::Context { context } => serde_json::json!({"$context": context}),
        }
    }
}

fn deserialize_relationship_targets<'de, D>(deserializer: D) -> Result<Vec<LoaderTarget>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let targets = match Value::deserialize(deserializer)? {
        Value::Array(values) => values,
        scalar => vec![scalar],
    };
    targets
        .into_iter()
        .map(|value| match value {
            Value::String(key) => Ok(LoaderTarget::Key(key)),
            Value::Object(map) if map.len() == 1 => {
                if let Some(key) = map.get("$ref").and_then(Value::as_str) {
                    Ok(LoaderTarget::Key(key.into()))
                } else if map.get("$context").and_then(Value::as_str) == Some(LOADING_SPACE) {
                    Ok(LoaderTarget::loading_space())
                } else {
                    Err(serde::de::Error::custom(
                        "expected a keyed target or $context loading_space",
                    ))
                }
            }
            _ => Err(serde::de::Error::custom("expected exactly one target identity")),
        })
        .collect()
}

#[derive(Debug, Clone)]
struct ParsedFile {
    relative_path: PathBuf,
    schema_name: String,
    import: ImportFile,
}

/// Decompiles JSON import files into TDL files under `out_dir`.
///
/// Each input may be either a single `.json` file or a directory tree containing
/// JSON import files. Directory inputs preserve relative paths in the output tree,
/// replacing each `.json` extension with `.tdl`. The returned paths are the TDL
/// files written during this run.
pub fn decompile_inputs(inputs: &[PathBuf], out_dir: &Path) -> Result<Vec<PathBuf>> {
    let project = parse_json_inputs_to_loader_fact_project(inputs)?;
    let mut written = Vec::new();

    for file in &project.files {
        let output = out_dir.join(file.relative_path.with_extension("tdl"));
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating output directory {}", parent.display()))?;
        }

        let contents = render_loader_fact_file(file)?;
        fs::write(&output, contents)
            .with_context(|| format!("writing decompiled TDL to {}", output.display()))?;
        written.push(output);
    }

    Ok(written)
}

/// Decompiles one JSON import document provided as a raw string.
///
/// This helper is intended for tests and embeddings that already have the import
/// contents in memory. Because it receives a single document, dependency names are
/// inferred only from that document and cannot be resolved through neighboring
/// files the way `decompile_inputs` can.
pub fn decompile_input_string(raw: &str, source_name: impl Into<PathBuf>) -> Result<String> {
    let source_name = source_name.into();
    let parsed = parse_import_file_contents(raw, &source_name, source_name.clone())?;
    let project = loader_fact_project_from_parsed(vec![parsed])?;
    let file = project
        .files
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no JSON import document was projected"))?;
    render_loader_fact_file(&file)
}

#[derive(Debug, Clone)]
pub struct RoundTripReport {
    pub decompiled_files: Vec<PathBuf>,
    pub compiled_files: Vec<PathBuf>,
}

pub fn roundtrip_json_inputs(
    inputs: &[PathBuf],
    tdl_out_dir: &Path,
    json_out_dir: &Path,
) -> Result<RoundTripReport> {
    let before = loader_fact_signature_for_inputs(inputs)?;
    let decompiled_files = decompile_inputs(inputs, tdl_out_dir)?;
    let compiled_files =
        crate::tdl_compiler::compile_inputs(&[tdl_out_dir.to_path_buf()], json_out_dir)?;
    let after = loader_fact_signature_for_inputs(&[json_out_dir.to_path_buf()])?;

    if before != after {
        return Err(anyhow!(
            "round-trip LoaderRefRep signatures differ\n{}",
            loader_fact_signature_diff(&before, &after)
        ));
    }

    Ok(RoundTripReport { decompiled_files, compiled_files })
}

/// Returns a deterministic, read-only projection of explicit loader facts.
///
/// This is the supported boundary for source-derived tools such as generators,
/// editors, and CI. It deliberately contains no resolved references, descriptor
/// products, populated defaults, or validation results.
pub fn inspect_loader_facts(inputs: &[PathBuf]) -> Result<LoaderFactProjection> {
    let project = parse_json_inputs_to_loader_fact_project(inputs)?;
    Ok(LoaderFactProjection::from_project(&project))
}

/// Projects one in-memory canonical loader JSON document into explicit loader facts.
///
/// This is the source-tooling boundary used by editor integrations after TDL has
/// mechanically lowered to canonical JSON. It deliberately does not resolve
/// references, construct loader holons, or inspect descriptor semantics.
pub fn inspect_loader_facts_json(
    raw: &str,
    source_name: impl Into<PathBuf>,
) -> Result<LoaderFactProjection> {
    let source_name = source_name.into();
    let parsed = parse_import_file_contents(raw, &source_name, source_name.clone())?;
    let project = loader_fact_project_from_parsed(vec![parsed])?;
    Ok(LoaderFactProjection::from_project(&project))
}

/// Compares normalized explicit loader facts from two JSON source inputs.
///
/// A relationship's targets remain an ordered array, so a target reorder is a
/// change. Properties and relationship names are keyed facts, so their source
/// spelling and JSON field order do not affect the result.
pub fn diff_loader_facts(left: &[PathBuf], right: &[PathBuf]) -> Result<LoaderFactDiff> {
    let left = inspect_loader_facts(left)?;
    let right = inspect_loader_facts(right)?;
    Ok(LoaderFactDiff::between(&left, &right))
}

/// Immutable source-tooling projection derived from `LoaderRefRep` content.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoaderFactProjection {
    files: Vec<LoaderFactProjectionFile>,
}

impl LoaderFactProjection {
    pub fn files(&self) -> &[LoaderFactProjectionFile] {
        &self.files
    }

    fn from_project(project: &LoaderFactProject) -> Self {
        let files = project
            .files
            .iter()
            .map(|file| {
                let mut holons = Vec::new();
                if file.emits_schema_holon {
                    if let Some(schema_holon) = &file.schema_holon {
                        holons.push(LoaderFactProjectionHolon::from_holon(schema_holon));
                    }
                }
                holons.extend(file.holons.iter().map(LoaderFactProjectionHolon::from_holon));
                holons.sort_by(|left, right| left.key.cmp(&right.key));
                LoaderFactProjectionFile {
                    path: normalize_relative_path(&file.relative_path),
                    schema_key: file.schema_key.clone(),
                    holons,
                }
            })
            .collect();
        Self { files }
    }
}

/// One file's explicit source facts.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoaderFactProjectionFile {
    path: String,
    schema_key: String,
    holons: Vec<LoaderFactProjectionHolon>,
}

impl LoaderFactProjectionFile {
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn schema_key(&self) -> &str {
        &self.schema_key
    }
    pub fn holons(&self) -> &[LoaderFactProjectionHolon] {
        &self.holons
    }
}

/// One holon's explicit source facts.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoaderFactProjectionHolon {
    key: String,
    descriptor_type: String,
    properties: BTreeMap<String, Value>,
    relationships: BTreeMap<String, Vec<LoaderTarget>>,
}

impl LoaderFactProjectionHolon {
    fn from_holon(holon: &LoaderFactHolon) -> Self {
        Self {
            key: holon.key.clone(),
            descriptor_type: holon.descriptor_type.clone(),
            properties: holon.properties.clone(),
            relationships: holon.relationships.clone(),
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn descriptor_type(&self) -> &str {
        &self.descriptor_type
    }
    pub fn properties(&self) -> &BTreeMap<String, Value> {
        &self.properties
    }
    pub fn relationships(&self) -> &BTreeMap<String, Vec<LoaderTarget>> {
        &self.relationships
    }
}

/// A deterministic semantic diff over explicit loader facts.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoaderFactDiff {
    changes: Vec<LoaderFactChange>,
}

impl LoaderFactDiff {
    pub fn changes(&self) -> &[LoaderFactChange] {
        &self.changes
    }
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    fn between(left: &LoaderFactProjection, right: &LoaderFactProjection) -> Self {
        let left = flattened_loader_facts(left);
        let right = flattened_loader_facts(right);
        let mut paths = left.keys().chain(right.keys()).cloned().collect::<Vec<_>>();
        paths.sort();
        paths.dedup();
        let changes = paths
            .into_iter()
            .filter_map(|path| match (left.get(&path), right.get(&path)) {
                (None, Some(after)) => Some(LoaderFactChange::added(path, after.clone())),
                (Some(before), None) => Some(LoaderFactChange::removed(path, before.clone())),
                (Some(before), Some(after)) if before != after => {
                    Some(LoaderFactChange::changed(path, before.clone(), after.clone()))
                }
                _ => None,
            })
            .collect();
        Self { changes }
    }
}

/// One explicit loader-fact addition, removal, or replacement.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoaderFactChange {
    path: String,
    kind: LoaderFactChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Value>,
}

impl LoaderFactChange {
    fn added(path: String, after: Value) -> Self {
        Self { path, kind: LoaderFactChangeKind::Added, before: None, after: Some(after) }
    }
    fn removed(path: String, before: Value) -> Self {
        Self { path, kind: LoaderFactChangeKind::Removed, before: Some(before), after: None }
    }
    fn changed(path: String, before: Value, after: Value) -> Self {
        Self { path, kind: LoaderFactChangeKind::Changed, before: Some(before), after: Some(after) }
    }

    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn kind(&self) -> LoaderFactChangeKind {
        self.kind
    }
    pub fn before(&self) -> Option<&Value> {
        self.before.as_ref()
    }
    pub fn after(&self) -> Option<&Value> {
        self.after.as_ref()
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoaderFactChangeKind {
    Added,
    Removed,
    Changed,
}

fn flattened_loader_facts(project: &LoaderFactProjection) -> BTreeMap<String, Value> {
    let mut facts = BTreeMap::new();
    for file in &project.files {
        let file_path = format!("files/{}", file.path);
        facts.insert(format!("{file_path}/schemaKey"), Value::String(file.schema_key.clone()));
        for holon in &file.holons {
            let holon_path = format!("{file_path}/holons/{}", holon.key);
            facts.insert(holon_path.clone(), Value::Bool(true));
            facts
                .insert(format!("{holon_path}/type"), Value::String(holon.descriptor_type.clone()));
            for (name, value) in &holon.properties {
                facts.insert(format!("{holon_path}/properties/{name}"), value.clone());
            }
            for (name, targets) in &holon.relationships {
                facts.insert(
                    format!("{holon_path}/relationships/{name}"),
                    serde_json::to_value(targets).expect("loader targets serialize"),
                );
            }
        }
    }
    facts
}

#[derive(Debug, Clone)]
struct DiscoveredFile {
    source_path: PathBuf,
    relative_path: PathBuf,
}

fn collect_input_files(inputs: &[PathBuf]) -> Result<Vec<DiscoveredFile>> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            collect_json_files(input, input, &mut files)?;
        } else if input.extension().and_then(|ext| ext.to_str()) == Some("json") {
            let relative_path =
                input.file_name().map(PathBuf::from).unwrap_or_else(|| input.clone());
            files.push(DiscoveredFile { source_path: input.clone(), relative_path });
        }
    }
    ensure_unique_relative_paths(&files)?;
    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(files)
}

fn collect_json_files(root: &Path, current: &Path, files: &mut Vec<DiscoveredFile>) -> Result<()> {
    for entry in fs::read_dir(current)
        .with_context(|| format!("reading input directory {}", current.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(root, &path, files)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json")
            && path.file_name().and_then(|name| name.to_str()) != Some("core-schema-bootstrap.json")
        {
            // This adjacent generated bootstrap configuration is consumed by
            // Conductora, not the Holon Loader's schema-import path.
            files.push(DiscoveredFile {
                source_path: path.clone(),
                relative_path: path.strip_prefix(root).map(Path::to_path_buf).unwrap_or_else(
                    |_| path.file_name().map(PathBuf::from).unwrap_or_else(|| path.clone()),
                ),
            });
        }
    }
    Ok(())
}

fn parse_files(discovered: &[DiscoveredFile]) -> Result<Vec<ParsedFile>> {
    let mut parsed = Vec::with_capacity(discovered.len());

    for discovered_file in discovered {
        let path = &discovered_file.source_path;
        let raw = fs::read_to_string(path)
            .with_context(|| format!("reading JSON import file {}", path.display()))?;
        parsed.push(parse_import_file_contents(&raw, path, discovered_file.relative_path.clone())?);
    }

    Ok(parsed)
}

fn parse_import_file_contents(
    raw: &str,
    source_path: &Path,
    relative_path: PathBuf,
) -> Result<ParsedFile> {
    let import: ImportFile = serde_json::from_str(raw)
        .with_context(|| format!("parsing JSON import file {}", source_path.display()))?;
    for holon in &import.holons {
        for relationship in &holon.relationships {
            if loader_relationship_requires_key(&relationship.name)
                && relationship.target.iter().any(|target| target.key().is_none())
            {
                return Err(anyhow!(
                    "{} on {} requires a keyed target",
                    relationship.name,
                    holon.key
                ));
            }
        }
    }
    let schema_name = infer_schema_name(&import)
        .with_context(|| format!("inferring schema name for {}", source_path.display()))?;
    Ok(ParsedFile { relative_path, schema_name, import })
}

#[derive(Debug, Clone)]
struct LoaderFactProject {
    files: Vec<LoaderFactFile>,
}

#[derive(Debug, Clone)]
struct LoaderFactFile {
    relative_path: PathBuf,
    meta: serde_json::Map<String, Value>,
    schema_key: String,
    schema_holon: Option<LoaderFactHolon>,
    emits_schema_holon: bool,
    holons: Vec<LoaderFactHolon>,
}

#[derive(Debug, Clone)]
struct LoaderFactHolon {
    key: String,
    descriptor_type: String,
    properties: BTreeMap<String, Value>,
    relationships: BTreeMap<String, Vec<LoaderTarget>>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct LoaderFactSignature {
    files: Vec<LoaderFactFileSignature>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct LoaderFactFileSignature {
    relative_path: String,
    meta: String,
    holons: Vec<LoaderFactHolonSignature>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct LoaderFactHolonSignature {
    key: String,
    descriptor_type: String,
    properties: Vec<(String, String)>,
    relationships: Vec<(String, Vec<LoaderTarget>)>,
}

fn parse_json_inputs_to_loader_fact_project(inputs: &[PathBuf]) -> Result<LoaderFactProject> {
    let files = collect_input_files(inputs)?;
    let parsed = parse_files(&files)?;
    loader_fact_project_from_parsed(parsed)
}

fn loader_fact_project_from_parsed(parsed: Vec<ParsedFile>) -> Result<LoaderFactProject> {
    let schema_owner_paths = json_schema_owner_paths(&parsed);
    let mut files = Vec::with_capacity(parsed.len());

    for parsed_file in parsed {
        let schema_key = parsed_file.schema_name.clone();
        let emits_schema_holon = schema_owner_paths
            .get(&schema_key)
            .map(|owner_path| owner_path == &parsed_file.relative_path)
            .unwrap_or(true);
        let mut schema_holon = None;
        let mut holons = Vec::new();

        for holon in parsed_file.import.holons {
            let projected = loader_fact_holon_from_record(holon);
            if projected.descriptor_type == "Schema.HolonType" {
                schema_holon = Some(projected);
            } else {
                holons.push(projected);
            }
        }

        files.push(LoaderFactFile {
            relative_path: parsed_file.relative_path,
            meta: parsed_file.import.meta.clone(),
            schema_key,
            schema_holon,
            emits_schema_holon,
            holons,
        });
    }

    Ok(LoaderFactProject { files })
}

fn json_schema_owner_paths(parsed: &[ParsedFile]) -> HashMap<String, PathBuf> {
    let mut owner_paths = HashMap::<String, PathBuf>::new();
    for file in parsed {
        let schema_name = file.schema_name.clone();
        let has_schema_holon =
            file.import.holons.iter().any(|holon| holon.descriptor_type == "Schema.HolonType");
        if !has_schema_holon {
            continue;
        }
        let existing_owner = owner_paths.get(&schema_name);
        let should_replace = existing_owner
            .map(|path| is_preferred_json_schema_owner(&file.relative_path, path))
            .unwrap_or(true);
        if should_replace {
            owner_paths.insert(schema_name, file.relative_path.clone());
        }
    }
    owner_paths
}

fn is_preferred_json_schema_owner(candidate: &Path, current: &Path) -> bool {
    let candidate_name = candidate.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let current_name = current.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    candidate_name.contains("root") && !current_name.contains("root")
}

fn loader_fact_holon_from_record(holon: HolonRecord) -> LoaderFactHolon {
    let mut relationships = BTreeMap::<String, Vec<LoaderTarget>>::new();
    for relationship in holon.relationships {
        relationships.entry(relationship.name).or_default().extend(relationship.target);
    }

    LoaderFactHolon {
        key: holon.key,
        descriptor_type: holon.descriptor_type,
        properties: holon
            .properties
            .into_iter()
            .map(|(name, value)| (canonical_loader_fact_property_name(&name), value))
            .collect(),
        relationships,
    }
}

fn canonical_loader_fact_property_name(name: &str) -> String {
    match name {
        "schema_name" => "SchemaName",
        "type_name" => "TypeName",
        "type_name_plural" => "TypeNamePlural",
        "display_name" => "DisplayName",
        "display_name_plural" => "DisplayNamePlural",
        "description" => "Description",
        "is_abstract_type" => "IsAbstractType",
        "is_definitional" => "IsDefinitional",
        "is_ordered" => "IsOrdered",
        "allows_duplicates" => "AllowsDuplicates",
        "deletion_semantic" => "DeletionSemantic",
        other => other,
    }
    .to_string()
}

fn loader_fact_signature_for_inputs(inputs: &[PathBuf]) -> Result<LoaderFactSignature> {
    let project = parse_json_inputs_to_loader_fact_project(inputs)?;
    Ok(loader_fact_signature(&project))
}

fn loader_fact_signature(project: &LoaderFactProject) -> LoaderFactSignature {
    let files = project
        .files
        .iter()
        .map(|file| {
            let mut holons = Vec::new();
            if file.emits_schema_holon {
                if let Some(schema_holon) = &file.schema_holon {
                    holons.push(loader_fact_holon_signature(schema_holon));
                }
            }
            holons.extend(file.holons.iter().map(loader_fact_holon_signature));
            LoaderFactFileSignature {
                relative_path: normalize_relative_path(&file.relative_path),
                meta: canonical_value_string(&Value::Object(file.meta.clone())),
                holons,
            }
        })
        .collect();
    LoaderFactSignature { files }
}

fn loader_fact_holon_signature(holon: &LoaderFactHolon) -> LoaderFactHolonSignature {
    LoaderFactHolonSignature {
        key: holon.key.clone(),
        descriptor_type: holon.descriptor_type.clone(),
        properties: ordered_loader_fact_properties(&holon.properties)
            .into_iter()
            .map(|(name, value)| (name, canonical_value_string(&value)))
            .collect(),
        relationships: ordered_loader_fact_relationships(&holon.relationships),
    }
}

fn canonical_value_string(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

fn loader_fact_signature_diff(
    expected: &LoaderFactSignature,
    actual: &LoaderFactSignature,
) -> String {
    let expected_text = format!("{expected:#?}");
    let actual_text = format!("{actual:#?}");
    format!("expected:\n{expected_text}\nactual:\n{actual_text}")
}

fn render_loader_fact_file(file: &LoaderFactFile) -> Result<String> {
    let mut out = String::new();
    let variant_targets = loader_fact_variant_targets(file);
    if !file.meta.is_empty() {
        out.push_str("meta {\n");
        for (name, value) in &file.meta {
            out.push_str(&format!("{}{}: {}\n", INDENT, name, canonical_value_string(value)));
        }
        out.push_str("}\n\n");
    }
    render_loader_fact_schema_decl(&mut out, file)?;

    for holon in &file.holons {
        out.push('\n');
        render_loader_fact_holon(&mut out, holon, &variant_targets)?;
    }

    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    Ok(out)
}

fn loader_fact_variant_targets(file: &LoaderFactFile) -> HashSet<String> {
    file.holons
        .iter()
        .filter_map(|holon| holon.relationships.get("Variants"))
        .flatten()
        .filter_map(|target| target.key().map(str::to_owned))
        .collect()
}

fn render_loader_fact_schema_decl(out: &mut String, file: &LoaderFactFile) -> Result<()> {
    let Some(schema_holon) = file.schema_holon.as_ref().filter(|_| file.emits_schema_holon) else {
        out.push_str(&format!("schema {}\n", render_reference_token(&file.schema_key)));
        return Ok(());
    };

    let depends_on = schema_holon.relationships.get("DependsOn").cloned().unwrap_or_default();
    let header_lines = header_lines_from_properties(&schema_holon.properties);
    let literal_properties = schema_literal_properties(&schema_holon.properties);
    let literal_relationships = schema_literal_relationships(&schema_holon.relationships);
    let has_body = !depends_on.is_empty()
        || !header_lines.is_empty()
        || !literal_properties.is_empty()
        || !literal_relationships.is_empty();

    if !has_body {
        out.push_str(&format!("schema {}\n", render_reference_token(&file.schema_key)));
        return Ok(());
    }

    out.push_str(&format!("schema {} {{\n", render_reference_token(&file.schema_key)));
    for dependency in depends_on.iter().filter_map(LoaderTarget::key) {
        out.push_str(&format!("{}depends_on {}\n", INDENT, render_reference_token(dependency)));
    }
    render_header_lines(out, 1, &header_lines);
    render_properties_block(out, 1, &literal_properties)?;
    render_relationships_block(out, 1, &literal_relationships);
    out.push_str("}\n");
    Ok(())
}

fn render_loader_fact_holon(
    out: &mut String,
    holon: &LoaderFactHolon,
    variant_targets: &HashSet<String>,
) -> Result<()> {
    let component_of_targets = holon.relationships.get("ComponentOf").cloned().unwrap_or_default();
    let type_name = holon.properties.get("TypeName").and_then(Value::as_str);
    let is_relationship_key = relationship_label_from_key(&holon.key).is_some();
    let use_variant_form = variant_targets.contains(&holon.key)
        && component_of_targets.len() == 1
        && !is_relationship_key;
    let shorthand_name = if use_variant_form
        && holon.properties.get("IsAbstractType").and_then(Value::as_bool) != Some(true)
    {
        local_loader_fact_variant_name(&holon.key)
    } else {
        local_loader_fact_type_name(&holon.key)
    };
    let type_name_matches_shorthand = type_name.map(|name| name == shorthand_name).unwrap_or(true);
    let use_holon_form =
        !use_variant_form && !is_relationship_key && component_of_targets.len() == 1;
    let declaration = if use_variant_form {
        "variant"
    } else if use_holon_form {
        "holon"
    } else {
        "instance"
    };
    let use_descriptor_form = use_variant_form || use_holon_form;

    out.push_str(&format!("{} {} {{\n", declaration, render_reference_token(&holon.key)));
    out.push_str(&format!("{}type {}\n", INDENT, render_reference_token(&holon.descriptor_type)));
    let rule_of = (declaration == "instance")
        .then(|| single_relationship_target(&holon.relationships, "RuleOf"))
        .flatten();
    if let Some(rule_of) = &rule_of {
        out.push_str(&format!("{}rule_of {}\n", INDENT, render_reference_token(rule_of)));
    }
    let cardinality_shorthand = (declaration == "instance"
        && holon.descriptor_type == "CardinalityConstraint.ConstraintType")
        .then(|| {
            holon.properties.get("Minimum").and_then(Value::as_i64).map(|minimum| {
                let maximum = holon
                    .properties
                    .get("Maximum")
                    .and_then(Value::as_i64)
                    .map_or_else(|| "*".to_string(), |maximum| maximum.to_string());
                (minimum, maximum)
            })
        })
        .flatten();
    if let Some((minimum, maximum)) = &cardinality_shorthand {
        out.push_str(&format!("{}cardinality {}..{}\n", INDENT, minimum, maximum));
    }
    if use_descriptor_form {
        if let Some(extends) = single_relationship_target(&holon.relationships, "Extends") {
            out.push_str(&format!("{}extends {}\n", INDENT, render_reference_token(&extends)));
        }
        if let Some(value_type) = single_relationship_target(&holon.relationships, "ValueType") {
            out.push_str(&format!("{}value {}\n", INDENT, render_reference_token(&value_type)));
        }
        if let Some(key_rule) = single_relationship_target(&holon.relationships, "InstanceKeyRule")
        {
            out.push_str(&format!(
                "{}instance_keyrule {}\n",
                INDENT,
                render_reference_token(&key_rule)
            ));
        }
    }
    let properties = ordered_loader_fact_properties(&holon.properties)
        .into_iter()
        .filter(|(name, _)| {
            !(use_descriptor_form && name == "TypeName" && type_name_matches_shorthand)
                && !(cardinality_shorthand.is_some()
                    && matches!(name.as_str(), "Minimum" | "Maximum"))
        })
        .collect::<Vec<_>>();
    let relationships = ordered_loader_fact_relationships(&holon.relationships)
        .into_iter()
        .filter_map(|(name, targets)| {
            if use_descriptor_form && name == "Extends" && targets.len() == 1 {
                return None;
            }
            if use_descriptor_form && name == "ValueType" && targets.len() == 1 {
                return None;
            }
            if use_descriptor_form && name == "InstanceKeyRule" && targets.len() == 1 {
                return None;
            }
            if rule_of.is_some() && name == "RuleOf" && targets.len() == 1 {
                return None;
            }
            if use_descriptor_form && name == "ComponentOf" && targets == component_of_targets {
                return None;
            }
            Some((name, targets))
        })
        .collect::<Vec<_>>();
    render_properties_block(out, 1, &properties)?;
    render_relationships_block(out, 1, &relationships);
    out.push_str("}\n");
    Ok(())
}

fn single_relationship_target(
    relationships: &BTreeMap<String, Vec<LoaderTarget>>,
    name: &str,
) -> Option<String> {
    let targets = relationships.get(name)?;
    if targets.len() == 1 {
        targets[0].key().map(str::to_owned)
    } else {
        None
    }
}

fn local_loader_fact_type_name(key: &str) -> &str {
    if let Some(name) = relationship_label_from_key(key) {
        return name;
    }
    key.split('.').next().unwrap_or(key)
}

fn local_loader_fact_variant_name(key: &str) -> &str {
    key.rsplit_once('.').map(|(_, local)| local).unwrap_or(key)
}

fn relationship_label_from_key(key: &str) -> Option<&str> {
    let (_, rest) = key.split_once(")-[")?;
    let (name, _) = rest.split_once("]->(")?;
    Some(name)
}

fn header_lines_from_properties(
    properties: &BTreeMap<String, Value>,
) -> Vec<(&'static str, String)> {
    [
        ("description", "Description"),
        ("display_name", "DisplayName"),
        ("display_plural", "DisplayNamePlural"),
        ("plural", "TypeNamePlural"),
    ]
    .into_iter()
    .filter_map(|(header_name, property_name)| {
        properties
            .get(property_name)
            .and_then(Value::as_str)
            .map(|value| (header_name, value.to_string()))
    })
    .collect()
}

fn schema_literal_properties(properties: &BTreeMap<String, Value>) -> Vec<(String, Value)> {
    ordered_loader_fact_properties(properties)
        .into_iter()
        .filter(|(name, _)| {
            !matches!(
                name.as_str(),
                "SchemaName"
                    | "Description"
                    | "DisplayName"
                    | "DisplayNamePlural"
                    | "TypeNamePlural"
            )
        })
        .collect()
}

fn schema_literal_relationships(
    relationships: &BTreeMap<String, Vec<LoaderTarget>>,
) -> Vec<(String, Vec<LoaderTarget>)> {
    ordered_loader_fact_relationships(relationships)
        .into_iter()
        .filter(|(name, _)| name != "DependsOn")
        .collect()
}

fn render_header_lines(out: &mut String, indent: usize, lines: &[(&'static str, String)]) {
    if lines.is_empty() {
        return;
    }
    out.push_str(&format!("{}header {{\n", INDENT.repeat(indent)));
    for (name, value) in lines {
        out.push_str(&format!("{}{}: {}\n", INDENT.repeat(indent + 1), name, json_literal(value)));
    }
    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
}

fn render_properties_block(
    out: &mut String,
    indent: usize,
    properties: &[(String, Value)],
) -> Result<()> {
    if properties.is_empty() {
        return Ok(());
    }
    out.push_str(&format!("{}properties {{\n", INDENT.repeat(indent)));
    for (name, value) in properties {
        out.push_str(&format!(
            "{}{}: {}\n",
            INDENT.repeat(indent + 1),
            name,
            property_literals::render(value)?
        ));
    }
    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
    Ok(())
}

fn render_relationships_block(
    out: &mut String,
    indent: usize,
    relationships: &[(String, Vec<LoaderTarget>)],
) {
    if relationships.is_empty() {
        return;
    }
    out.push_str(&format!("{}relationships {{\n", INDENT.repeat(indent)));
    for (name, targets) in relationships {
        out.push_str(&format!(
            "{}{} -> {}\n",
            INDENT.repeat(indent + 1),
            if name == LOADING_SPACE { render_reference_token(name) } else { name.clone() },
            render_relationship_targets(targets)
        ));
    }
    out.push_str(&format!("{}}}\n", INDENT.repeat(indent)));
}

fn ordered_loader_fact_properties(properties: &BTreeMap<String, Value>) -> Vec<(String, Value)> {
    let preferred = [
        "SchemaName",
        "TypeName",
        "TypeNamePlural",
        "DisplayName",
        "DisplayNamePlural",
        "Description",
        "IsAbstractType",
        "DefinesInstanceTypeKind",
        "IsDefinitional",
        "IsOrdered",
        "AllowsDuplicates",
        "Minimum",
        "Maximum",
        "DeletionSemantic",
        "IsValueRequired",
        "DefaultValue",
    ];
    order_loader_fact_entries(properties, &preferred)
}

fn ordered_loader_fact_relationships(
    relationships: &BTreeMap<String, Vec<LoaderTarget>>,
) -> Vec<(String, Vec<LoaderTarget>)> {
    let preferred = [
        "Extends",
        "ComponentOf",
        "DependsOn",
        "SourceType",
        "TargetType",
        "ValueType",
        "InstanceKeyRule",
        "RuleOf",
        "HasInverse",
        "Variants",
        "InstanceProperties",
        "InstanceRelationships",
        "AffordsCommand",
        "AffordsDance",
        "AffordsOperator",
    ];
    order_loader_fact_entries(relationships, &preferred)
}

fn order_loader_fact_entries<T: Clone>(
    values: &BTreeMap<String, T>,
    preferred: &[&str],
) -> Vec<(String, T)> {
    let mut remaining = values.clone();
    let mut ordered = Vec::with_capacity(remaining.len());
    for name in preferred {
        if let Some(value) = remaining.remove(*name) {
            ordered.push(((*name).to_string(), value));
        }
    }
    ordered.extend(remaining);
    ordered
}

fn render_reference_token(value: &str) -> String {
    json_literal(value)
}

fn ensure_unique_relative_paths(files: &[DiscoveredFile]) -> Result<()> {
    let mut seen = HashMap::<String, PathBuf>::new();
    for file in files {
        let key = normalize_relative_path(&file.relative_path);
        if let Some(existing) = seen.insert(key.clone(), file.source_path.clone()) {
            return Err(anyhow!(
                "duplicate relative input path `{key}` from {} and {}; use a single input root or rename one path",
                existing.display(),
                file.source_path.display()
            ));
        }
    }
    Ok(())
}

fn normalize_relative_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn infer_schema_name(import: &ImportFile) -> Option<String> {
    import
        .holons
        .iter()
        .find(|holon| holon.descriptor_type == "Schema.HolonType")
        .and_then(schema_name_from_holon)
        .or_else(|| import.holons.iter().find_map(component_of_schema_name))
        // Instance-only files have no descriptor ownership edge to recover scope from.
        // Read their explicit source scope without adding ComponentOf to any instance.
        .or_else(|| {
            import
                .meta
                .get("schema_key")
                .and_then(Value::as_str)
                .filter(|key| !key.trim().is_empty())
                .map(str::to_owned)
        })
}

fn schema_name_from_holon(holon: &HolonRecord) -> Option<String> {
    string_property(&holon.properties, "SchemaName")
        .or_else(|| string_property(&holon.properties, "schema_name"))
        .or_else(|| component_of_schema_name(holon))
}

fn component_of_schema_name(holon: &HolonRecord) -> Option<String> {
    relationship_targets(holon, "ComponentOf").into_iter().next()
}

fn render_relationship_targets(targets: &[LoaderTarget]) -> String {
    let render = |target: &LoaderTarget| match target {
        LoaderTarget::Key(key) => render_reference_token(key),
        LoaderTarget::Context { context: LoaderContext::LoadingSpace } => LOADING_SPACE.into(),
    };
    if let [target] = targets {
        render(target)
    } else {
        format!("[{}]", targets.iter().map(render).collect::<Vec<_>>().join(", "))
    }
}

fn relationship_targets(holon: &HolonRecord, name: &str) -> Vec<String> {
    holon
        .relationships
        .iter()
        .filter(|relationship| relationship.name == name)
        .flat_map(|relationship| relationship.target.iter())
        .filter_map(|target| target.key().map(str::to_owned))
        .collect()
}

fn string_property(properties: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    properties.get(key).and_then(Value::as_str).map(ToString::to_string)
}

fn json_literal(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{}\"", value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tdl_compiler::compile_inputs;
    use std::{
        env,
        io::Write,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn generated_fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("generated")
            .join("json-imports")
    }

    fn temp_out_dir() -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        env::temp_dir().join(format!("map-schema-decompile-{nanos}"))
    }

    fn temp_roundtrip_tdl_dir() -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        env::temp_dir().join(format!("map-schema-roundtrip-tdl-{nanos}"))
    }

    fn temp_roundtrip_json_dir() -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        env::temp_dir().join(format!("map-schema-roundtrip-json-{nanos}"))
    }

    fn temp_domain_json_dir() -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        env::temp_dir().join(format!("map-schema-domain-json-{nanos}"))
    }

    fn copy_directory_tree(source: &Path, target: &Path) -> Result<()> {
        fs::create_dir_all(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let path = entry.path();
            let target_path = target.join(entry.file_name());
            if path.is_dir() {
                copy_directory_tree(&path, &target_path)?;
            } else {
                fs::copy(&path, &target_path)?;
            }
        }
        Ok(())
    }

    fn write_json_file(path: &Path, contents: &str) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create(path)?;
        file.write_all(contents.as_bytes())?;
        Ok(())
    }

    fn discovered_json_file_count(root: &Path) -> Result<usize> {
        Ok(collect_input_files(&[root.to_path_buf()])?.len())
    }

    #[test]
    fn decompiles_schema_depends_on_relationships_into_tdl_dependencies() -> Result<()> {
        let out_dir = temp_out_dir();
        let source_file = generated_fixture_dir().join("test/book-person-inverse.json");
        decompile_inputs(&[source_file], &out_dir)?;

        let tdl = fs::read_to_string(out_dir.join("book-person-inverse.tdl"))?;

        assert!(tdl.contains(
            "schema \"BookAuthorInverseSchema\" {\n  depends_on \"MAP Core Schema-v0.0.12\""
        ));

        Ok(())
    }

    #[test]
    fn decompiles_single_rule_of_relationship_as_rule_of_clause() -> Result<()> {
        let tdl = decompile_input_string(
            r#"{
  "holons": [
    {
      "key": "Example.Schema",
      "type": "Schema.HolonType",
      "properties": { "SchemaName": "Example.Schema" }
    },
    {
      "key": "DisplayName.StringLengthConstraint",
      "type": "StringLengthConstraint.ConstraintType",
      "properties": { "ConstraintName": "DisplayName", "Minimum": 1 },
      "relationships": [
        { "name": "RuleOf", "target": [{ "$ref": "Example.Schema" }] }
      ]
    }
  ]
}"#,
            "rule-of.json",
        )?;

        assert!(tdl.contains("rule_of \"Example.Schema\""));
        assert!(!tdl.contains("RuleOf ->"));
        Ok(())
    }

    #[test]
    fn roundtrip_json_preserves_generated_core_schema_loader_fact_signature() -> Result<()> {
        let source_dir = generated_fixture_dir();
        let decompiled_tdl_dir = temp_roundtrip_tdl_dir();
        let roundtrip_json_dir = temp_roundtrip_json_dir();
        let expected_json_file_count = discovered_json_file_count(&source_dir)?;

        let decompiled_files = decompile_inputs(&[source_dir.clone()], &decompiled_tdl_dir)?;
        assert_eq!(
            decompiled_files.len(),
            expected_json_file_count,
            "decompile should emit one TDL file per discovered JSON input"
        );

        let roundtrip_files = compile_inputs(&[decompiled_tdl_dir], &roundtrip_json_dir)?;
        assert_eq!(roundtrip_files.len(), expected_json_file_count);
        assert_eq!(
            loader_fact_signature_for_inputs(&[source_dir])?,
            loader_fact_signature_for_inputs(&[roundtrip_json_dir])?
        );

        Ok(())
    }

    #[test]
    fn explicit_local_names_roundtrip_in_descriptor_form() -> Result<()> {
        use crate::tdl_compiler::compile_input_string;
        for form in ["holon", "value", "enum", "property", "variant"] {
            let source = format!("schema Example\n{form} Shorthand.Type {{\n type Meta.Type\n TypeName \"Authored\"\n}}\n");
            let compiled = compile_input_string(&source, "names.tdl")?;
            let decompiled = decompile_input_string(&compiled, "names.json")?;
            assert!(decompiled.contains("holon \"Shorthand.Type\""), "{decompiled}");
            assert!(decompiled.contains("TypeName"), "{decompiled}");
            let recompiled = compile_input_string(&decompiled, "names.tdl")?;
            assert_eq!(
                serde_json::from_str::<Value>(&compiled)?,
                serde_json::from_str::<Value>(&recompiled)?
            );
        }
        Ok(())
    }

    #[test]
    fn inline_variant_explicit_name_roundtrips_as_a_variant() -> Result<()> {
        use crate::tdl_compiler::compile_input_string;
        let source = r#"schema Example
 enum Choice.ValueType {
  type Meta.Type
  variants {
   variant Label {
    type Meta.Variant
    TypeName "Authored"
   }
  }
 }
"#;
        let compiled = compile_input_string(source, "variants.tdl")?;
        let decompiled = decompile_input_string(&compiled, "variants.json")?;
        assert!(decompiled.contains("variant \"Choice.ValueType.Label\""), "{decompiled}");
        let recompiled = compile_input_string(&decompiled, "variants.tdl")?;
        assert_eq!(
            serde_json::from_str::<Value>(&compiled)?,
            serde_json::from_str::<Value>(&recompiled)?
        );
        Ok(())
    }

    #[test]
    fn loading_space_roundtrips_without_conflating_a_quoted_key() -> Result<()> {
        let source = r#"
schema "Contextual examples"
instance Example {
  type Example.HolonType
  relationships {
    Scalar -> loading_space
    Single -> [loading_space]
    Inline -> [loading_space, "loading_space", loading_space]
    Multiline -> [
      loading_space,
      "loading_space",
      loading_space
    ]
    "loading_space" -> "loading_space"
  }
}
"#;
        let compiled = tdl_compiler::compile_input_string(source, "contextual.tdl")?;
        let emitted = decompile_input_string(&compiled, "contextual.json")?;
        let recompiled = tdl_compiler::compile_input_string(&emitted, "contextual.tdl")?;
        let json: Value = serde_json::from_str(&compiled)?;
        assert_eq!(json, serde_json::from_str::<Value>(&recompiled)?);
        let relationships = json["holons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|holon| holon["key"] == "Example")
            .unwrap()["relationships"]
            .as_array()
            .unwrap();
        let target =
            |name| &relationships.iter().find(|rel| rel["name"] == name).unwrap()["target"];
        let contextual = serde_json::json!({"$context":"loading_space"});
        let keyed = serde_json::json!({"$ref":"loading_space"});
        assert_eq!(target("Scalar"), &serde_json::json!([contextual]));
        assert_eq!(target("Single"), &serde_json::json!([contextual]));
        for name in ["Inline", "Multiline"] {
            assert_eq!(target(name), &serde_json::json!([contextual, keyed, contextual]));
        }
        assert_eq!(target("loading_space"), &serde_json::json!([keyed]));
        assert!(emitted.contains("Scalar -> loading_space"));
        assert!(emitted.contains(r#""loading_space" -> "loading_space""#));
        Ok(())
    }

    #[test]
    fn bare_loading_space_is_reserved_outside_relationship_targets() {
        for body in [
            "instance loading_space {\n type T\n}",
            "instance X {\n type loading_space\n}",
            "holon X {\n type T\n extends loading_space\n}",
            "relationship R {\n type T\n source loading_space\n target Y\n}",
            "relationship R {\n type T\n source X\n target loading_space\n}",
            "relationship (loading_space)-[R]->(Y) {\n type T\n source X\n target Y\n}",
            "relationship (X)-[R]->(loading_space) {\n type T\n source X\n target Y\n}",
            "instance X {\n type T\n relationships {\n loading_space -> X\n }\n}",
            "instance X {\n type T\n relationships {\n InstanceProperties -> loading_space\n }\n}",
        ] {
            let error =
                tdl_compiler::compile_input_string(&format!("schema S\n{body}"), "reserved.tdl")
                    .unwrap_err();
            assert!(
                format!("{error:#}").contains("loading_space")
                    || format!("{error:#}").contains("requires a keyed target"),
                "{body}: {error:#}"
            );
        }
        assert!(tdl_compiler::compile_input_string("schema loading_space\n", "schema.tdl").is_err());
        assert!(tdl_compiler::compile_input_string(
            "schema S\ninstance \"loading_space\" {\n type \"loading_space\"\n}",
            "quoted.tdl"
        )
        .is_ok());
    }

    #[test]
    fn decompiler_rejects_malformed_context_and_descriptor_targets() {
        for (name, target) in [
            ("Links", serde_json::json!({"$context":"unknown"})),
            ("Links", serde_json::json!({"$context":"loading_space","$ref":"key"})),
            ("Links", serde_json::json!({})),
            ("Extends", serde_json::json!({"$context":"loading_space"})),
        ] {
            let input = serde_json::json!({"meta":{"schema":"S"},"holons":[{"key":"S","type":"Schema.HolonType",
                "relationships":[{"name":name,"target":target}]}]});
            assert!(decompile_input_string(&input.to_string(), "bad.json").is_err());
        }
    }

    #[test]
    fn tdl_json_roundtrip_preserves_template_source_escapes() -> Result<()> {
        use crate::tdl_compiler::compile_input_string;

        let source = r#"
schema "MAP Core Schema-v0.0.11" {
}

instance EscapedTemplate.FormatRule {
  type FormatRule.KeyRuleType
  rule_of "MAP Core Schema-v0.0.11"
  TypeName "EscapedTemplate"
  TemplateString "{{ }} \\[ \\] \\\\ \\$0 {0}"
  relationships {
    TemplateParameters -> DisplayName.PropertyType
  }
}
"#;
        let compiled = compile_input_string(source, "template.tdl")?;
        let decompiled = decompile_input_string(&compiled, "template.json")?;
        let recompiled = compile_input_string(&decompiled, "template.tdl")?;

        for json in [&compiled, &recompiled] {
            let document: Value = serde_json::from_str(json)?;
            let template = document["holons"]
                .as_array()
                .unwrap()
                .iter()
                .find(|holon| holon["key"] == "EscapedTemplate.FormatRule")
                .unwrap();
            assert_eq!(
                template["properties"]["TemplateString"].as_str(),
                Some(r"{{ }} \[ \] \\ \$0 {0}")
            );
        }
        Ok(())
    }

    #[test]
    fn decompiler_preserves_normalized_relationship_pair_facts() -> Result<()> {
        let out_dir = temp_out_dir();
        decompile_inputs(&[generated_fixture_dir()], &out_dir)?;

        let relationship_types =
            std::fs::read_to_string(out_dir.join("core/relationship-types.tdl"))?;

        assert!(relationship_types
            .contains("instance \"(TypeDescriptor)-[ComponentOf]->(Schema.HolonType)\""));
        assert!(relationship_types
            .contains("HasInverse -> \"(Schema.HolonType)-[Components]->(TypeDescriptor)\""));
        assert!(!relationship_types.contains(
            "HasInverse -> [\"(Schema.HolonType)-[Components]->(TypeDescriptor)\", \"Components\"]"
        ));
        assert!(relationship_types.contains("SourceType -> \"TypeDescriptor\""));
        assert!(relationship_types.contains("TargetType -> \"Schema.HolonType\""));

        Ok(())
    }

    #[test]
    fn instance_only_import_requires_explicit_schema_scope() -> Result<()> {
        let mut import: ImportFile = serde_json::from_value(serde_json::json!({
            "holons": [{
                "key": "Example.Theme",
                "type": "Theme.HolonType",
                "relationships": []
            }]
        }))?;
        assert_eq!(infer_schema_name(&import), None);
        import.meta.insert("schema_key".into(), Value::String(" ".into()));
        assert_eq!(infer_schema_name(&import), None);
        import.meta.insert("schema_key".into(), Value::String("Example.Schema".into()));
        assert_eq!(infer_schema_name(&import).as_deref(), Some("Example.Schema"));
        assert!(import.holons[0].relationships.is_empty());
        Ok(())
    }

    #[test]
    fn decompile_and_compile_arbitrary_json_directory_preserves_nested_paths_and_dependencies(
    ) -> Result<()> {
        let source_dir = temp_domain_json_dir();
        let copied_input_dir = source_dir.join("domain/core-schema");
        copy_directory_tree(&generated_fixture_dir(), &copied_input_dir)?;
        let expected_file_count = discovered_json_file_count(&source_dir)?;

        let decompiled_dir = temp_out_dir();
        let decompiled_files = decompile_inputs(&[source_dir.clone()], &decompiled_dir)?;
        assert_eq!(decompiled_files.len(), expected_file_count);
        assert!(decompiled_files
            .iter()
            .any(|path| { path.to_string_lossy().ends_with("domain/core-schema/core/root.tdl") }));
        assert!(decompiled_files.iter().any(|path| {
            path.to_string_lossy().ends_with("domain/core-schema/dance/schema.tdl")
        }));

        let roundtrip_json_dir = temp_roundtrip_json_dir();
        let roundtrip_files = compile_inputs(&[decompiled_dir], &roundtrip_json_dir)?;
        assert_eq!(roundtrip_files.len(), expected_file_count);
        assert_eq!(
            loader_fact_signature_for_inputs(&[source_dir])?,
            loader_fact_signature_for_inputs(&[roundtrip_json_dir])?
        );

        Ok(())
    }

    #[test]
    fn decompile_rejects_duplicate_relative_paths_across_input_roots() -> Result<()> {
        let root_a = temp_domain_json_dir().join("root-a");
        let root_b = temp_domain_json_dir().join("root-b");
        let out_dir = temp_out_dir();
        let json = r#"{
  "meta": {},
  "holons": [
    {
      "key": "Example Schema-v0.0.1",
      "type": "Schema.HolonType",
      "properties": {
        "schema_name": "Example Schema-v0.0.1"
      }
    }
  ]
}"#;

        write_json_file(&root_a.join("same.json"), json)?;
        write_json_file(&root_b.join("same.json"), json)?;

        let error = decompile_inputs(&[root_a, root_b], &out_dir).expect_err("duplicate paths");
        assert!(error.to_string().contains("duplicate relative input path `same.json`"));

        Ok(())
    }

    #[test]
    fn inspect_exposes_only_normalized_explicit_loader_facts() -> Result<()> {
        let input_dir = temp_domain_json_dir();
        write_json_file(
            &input_dir.join("schema.json"),
            r#"{
  "holons": [
    {
      "key": "Example.Schema",
      "type": "Schema.HolonType",
      "properties": { "schema_name": "Example.Schema" }
    },
    {
      "key": "Example.Type",
      "type": "TypeDescriptor",
      "properties": { "description": "An explicit value" },
      "relationships": [
        { "name": "ComponentOf", "target": [{ "$ref": "Example.Schema" }] },
        { "name": "InstanceRelationships", "target": [{ "$ref": "First" }, { "$ref": "Second" }] }
      ]
    }
  ]
}"#,
        )?;

        let projection = inspect_loader_facts(&[input_dir])?;
        let rendered = serde_json::to_value(&projection)?;
        assert_eq!(rendered["files"][0]["path"], "schema.json");
        assert!(rendered["files"][0].get("meta").is_none());
        assert_eq!(
            rendered["files"][0]["holons"][1]["properties"]["Description"],
            "An explicit value"
        );
        assert_eq!(
            rendered["files"][0]["holons"][1]["relationships"]["InstanceRelationships"],
            serde_json::json!(["First", "Second"])
        );
        Ok(())
    }

    #[test]
    fn diff_reports_explicit_literal_omission_and_relationship_order_changes() -> Result<()> {
        let left_dir = temp_domain_json_dir();
        let right_dir = temp_domain_json_dir();
        let left = r#"{
  "meta": { "generated_at": "before" },
  "holons": [
    { "key": "Example.Schema", "type": "Schema.HolonType", "properties": { "schema_name": "Example.Schema" } },
    {
      "key": "Example.Type", "type": "TypeDescriptor",
      "properties": { "description": "before", "obsolete": true },
      "relationships": [{ "name": "InstanceRelationships", "target": [{ "$ref": "First" }, { "$ref": "Second" }] }]
    }
  ]
}"#;
        let right = r#"{
  "meta": { "generated_at": "after" },
  "holons": [
    { "key": "Example.Schema", "type": "Schema.HolonType", "properties": { "schema_name": "Example.Schema" } },
    {
      "key": "Example.Type", "type": "TypeDescriptor",
      "properties": { "description": "after", "introduced": false },
      "relationships": [{ "name": "InstanceRelationships", "target": [{ "$ref": "Second" }, { "$ref": "First" }] }]
    },
    {
      "key": "Example.Added", "type": "TypeDescriptor"
    }
  ]
}"#;
        write_json_file(&left_dir.join("schema.json"), left)?;
        write_json_file(&right_dir.join("schema.json"), right)?;

        let diff = diff_loader_facts(&[left_dir], &[right_dir])?;
        let rendered = serde_json::to_value(&diff)?;
        let changes = rendered["changes"].as_array().expect("changes array");
        assert_eq!(changes.len(), 6, "volatile import metadata must not affect the diff");
        assert!(changes.iter().any(|change| {
            change["path"] == "files/schema.json/holons/Example.Added" && change["kind"] == "added"
        }));
        assert!(changes.iter().any(|change| {
            change["path"] == "files/schema.json/holons/Example.Type/properties/Description"
                && change["kind"] == "changed"
        }));
        assert!(changes.iter().any(|change| {
            change["path"] == "files/schema.json/holons/Example.Type/properties/obsolete"
                && change["kind"] == "removed"
        }));
        assert!(changes.iter().any(|change| {
            change["path"] == "files/schema.json/holons/Example.Type/properties/introduced"
                && change["kind"] == "added"
        }));
        assert!(changes.iter().any(|change| {
            change["path"]
                == "files/schema.json/holons/Example.Type/relationships/InstanceRelationships"
                && change["kind"] == "changed"
        }));
        Ok(())
    }
}
pub mod bootstrap_bundle;
