//! Static binding of authored TDL keys across a source corpus.
//!
//! This provisional summary is subordinate to the specifications in DevDocs.
//!
//! - Keys must be unique across the entire corpus, a stricter requirement than
//!   the per-closure uniqueness in Schema Design §9.6.
//! - ComponentOf and RuleOf identify the owning Schema. For either end of a
//!   reference, use the declaring file's Schema only when there is no owner.
//! - Check type (DescribedBy) and every lowered relationship key within the
//!   source package and its transitive dependency closure. Exclude contextual
//!   targets, relationship names, property values and materialized inverses.
//! - Infrastructure records ancestry. TDL rejects authored Predecessor edges.
//! - Schema DependsOn targets must name defined Schemas. Report each cycle
//!   and continue checking references.
//! - Components and Rules need a direct dependency on each external target's
//!   owner, except for the ownership references themselves.

use crate::{
    editor_service::file_uri,
    source_provenance::{LoaderFactIdentity, SourceRange},
    tdl_compiler::{analyze_sources, collect_tdl_files, SourceAnalysis},
    LoaderFactProjectionHolon, LoaderTarget,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

/// A failed reference check at the source occurrence that supplied the key.
#[derive(Debug)]
struct SourceBindingFinding {
    code: &'static str,
    message: String,
    uri: String,
    range: SourceRange,
}

struct Definition<'a> {
    schema: &'a str,
    owners: BTreeSet<&'a str>,
}

impl<'a> Definition<'a> {
    /// Invalid ownership is diagnosed on the ownership references themselves.
    fn package(&self, dependencies: &Dependencies<'a>) -> Option<&'a str> {
        match self.owners.len() {
            0 => Some(self.schema),
            1 => self.owners.first().copied().filter(|key| dependencies.contains_key(key)),
            _ => None,
        }
    }
}

fn targets<'a>(holon: &'a LoaderFactProjectionHolon, name: &str) -> impl Iterator<Item = &'a str> {
    holon.relationships().get(name).into_iter().flatten().filter_map(LoaderTarget::key)
}

type Dependencies<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

fn closure<'a>(schema: &'a str, dependencies: &Dependencies<'a>) -> BTreeSet<&'a str> {
    let mut reachable = BTreeSet::new();
    let mut pending = vec![schema];
    while let Some(key) = pending.pop() {
        if reachable.insert(key) {
            if let Some(edges) = dependencies.get(key) {
                pending.extend(edges.iter().copied());
            }
        }
    }
    reachable
}

/// Group simple cycles by closing edge. Starting only at the smallest key in
/// each cycle avoids rotations. Skip branches that cannot reach the start.
fn dependency_cycles<'a>(
    dependencies: &Dependencies<'a>,
    closures: &Dependencies<'a>,
) -> BTreeMap<(&'a str, &'a str), Vec<String>> {
    let mut cycles = BTreeMap::new();
    for &start in dependencies.keys() {
        let mut pending = vec![vec![start]];
        while let Some(path) = pending.pop() {
            let current = path[path.len() - 1];
            for &next in &dependencies[current] {
                if next == start {
                    let message = format!("{} -> {start}", path.join(" -> "));
                    cycles.entry((current, start)).or_insert_with(Vec::new).push(message);
                } else if next > start
                    && !path.contains(&next)
                    && closures.get(next).is_some_and(|reachable| reachable.contains(start))
                {
                    let mut branch = path.clone();
                    branch.push(next);
                    pending.push(branch);
                }
            }
        }
    }
    cycles
}

struct BindingIndex<'a> {
    definitions: BTreeMap<&'a str, Definition<'a>>,
    dependencies: Dependencies<'a>,
    closures: Dependencies<'a>,
}

impl BindingIndex<'_> {
    fn check(&self, source: &str, name: &str, target: &str) -> Option<(&'static str, String)> {
        let subject = &self.definitions[source];
        let ownership = matches!(name, "ComponentOf" | "RuleOf");
        if ownership || (name == "DependsOn" && source == subject.schema) {
            if !self.dependencies.contains_key(target) {
                return Some(("SOURCE_UNRESOLVED_REFERENCE", "expected a defined Schema".into()));
            }
            if ownership && subject.owners.len() > 1 {
                return Some((
                    "SOURCE_MULTIPLE_OWNERS",
                    "ComponentOf and RuleOf must identify a single owning Schema".into(),
                ));
            }
            return None;
        }
        let Some(definition) = self.definitions.get(target) else {
            return Some(("SOURCE_UNRESOLVED_REFERENCE", "no definition in source corpus".into()));
        };
        let package = subject.package(&self.dependencies)?;
        let target_package = definition.package(&self.dependencies)?;
        if !self.closures[package].contains(target_package) {
            return Some((
                "SOURCE_REFERENCE_OUTSIDE_CLOSURE",
                format!(
                    "Schema `{target_package}` is outside the dependency closure of `{package}`"
                ),
            ));
        }
        if !subject.owners.is_empty()
            && package != target_package
            && !self.dependencies[package].contains(target_package)
        {
            return Some((
                "SOURCE_MISSING_DIRECT_DEPENDENCY",
                format!("Schema `{package}` must declare depends_on \"{target_package}\""),
            ));
        }
        None
    }
}

/// Check a single, jointly analyzed corpus after handling compiler diagnostics.
/// The compiler has already rejected duplicate keys across all source roots.
fn check_source_binding(analyses: &[SourceAnalysis]) -> Vec<SourceBindingFinding> {
    let mut definitions = BTreeMap::new();
    let mut dependencies = Dependencies::new();
    for file in analyses.iter().flat_map(|analysis| analysis.loader_facts.files()) {
        let schema = file.schema_key();
        for holon in file.holons() {
            if holon.key() == schema {
                dependencies.insert(schema, targets(holon, "DependsOn").collect());
            }
            let owners = targets(holon, "ComponentOf").chain(targets(holon, "RuleOf")).collect();
            definitions.insert(holon.key(), Definition { schema, owners });
        }
    }

    let closures = dependencies.keys().map(|&key| (key, closure(key, &dependencies))).collect();
    let mut cycles = dependency_cycles(&dependencies, &closures);
    let index = BindingIndex { definitions, dependencies, closures };
    let mut findings = Vec::new();
    for analysis in analyses {
        let mut ranges = BTreeMap::new();
        for entry in &analysis.provenance {
            if let LoaderFactIdentity::Relationship { name, occurrence } = &entry.fact {
                ranges.insert((entry.holon_key.as_str(), name.as_str(), *occurrence), &entry.range);
            }
        }
        for file in analysis.loader_facts.files() {
            for holon in file.holons() {
                let source = holon.key();
                let relationships = holon.relationships().iter().flat_map(|(name, endpoints)| {
                    endpoints.iter().enumerate().filter_map(move |(i, endpoint)| {
                        endpoint.key().map(|key| (name.as_str(), i, key))
                    })
                });
                let descriptor = ("DescribedBy", 0, holon.descriptor_type());
                for (name, occurrence, target) in std::iter::once(descriptor).chain(relationships) {
                    // Repeated declarations of the same edge close the same cycles.
                    if name == "DependsOn" {
                        if let Some(messages) = cycles.remove(&(source, target)) {
                            for message in messages {
                                findings.push(SourceBindingFinding {
                                    code: "SOURCE_DEPENDENCY_CYCLE",
                                    message,
                                    uri: analysis.uri.clone(),
                                    range: ranges[&(source, name, occurrence)].clone(),
                                });
                            }
                        }
                    }
                    if let Some((code, reason)) = index.check(source, name, target) {
                        findings.push(SourceBindingFinding {
                            code,
                            message: format!("`{source}` {name} -> `{target}`: {reason}"),
                            uri: analysis.uri.clone(),
                            range: ranges[&(source, name, occurrence)].clone(),
                        });
                    }
                }
            }
        }
    }
    findings.sort_by(|a, b| {
        (&a.uri, a.range.start, &a.message).cmp(&(&b.uri, b.range.start, &b.message))
    });
    findings
}

/// Analyze all roots together and render one-based file locations for CI.
pub fn verify_source_roots(roots: &[PathBuf]) -> Result<Vec<String>> {
    ensure!(!roots.is_empty(), "expected at least one TDL root");
    let mut paths = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for root in roots {
        // Relative output paths need only be unique within each compilation root.
        let files = collect_tdl_files(std::slice::from_ref(root))?;
        ensure!(!files.is_empty(), "no TDL sources in {}", root.display());
        for file in files {
            let path = file.source_path;
            let uri = file_uri(&path.canonicalize()?);
            let source =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            sources.insert(uri.clone(), source);
            paths.insert(uri, path);
        }
    }
    let analyses = analyze_sources(&sources);
    Ok(render_diagnostics(&analyses, &paths))
}

fn render_diagnostics(
    analyses: &[SourceAnalysis],
    paths: &BTreeMap<String, PathBuf>,
) -> Vec<String> {
    let diagnostic_line = |uri: &str, range: &SourceRange, code: &str, message: &str| {
        (&paths[uri], range.start, format!("{code} {message}"))
    };
    let mut lines = Vec::new();
    for analysis in analyses {
        for diagnostic in &analysis.diagnostics {
            lines.push(diagnostic_line(
                &analysis.uri,
                &diagnostic.range,
                &diagnostic.code,
                &diagnostic.message,
            ));
        }
    }
    // Recovery withholds invalid and duplicate definitions, which would cause cascading errors.
    if lines.is_empty() {
        for finding in check_source_binding(analyses) {
            lines.push(diagnostic_line(
                &finding.uri,
                &finding.range,
                finding.code,
                &finding.message,
            ));
        }
    }
    lines.sort();
    lines
        .into_iter()
        .map(|(path, start, message)| {
            format!("{}:{}:{} {message}", path.display(), start.line + 1, start.character + 1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORE: &str = "schema Core\nholon Schema.HolonType {\n type Schema.HolonType\n}\n";
    const MIDDLE: &str =
        "schema Middle {\n depends_on Core\n}\nholon Base {\n type Schema.HolonType\n}\n";
    const APP: &str = "schema App {\n depends_on Middle\n}\n";

    fn check(files: &[&str]) -> Vec<SourceBindingFinding> {
        let sources = std::iter::once(&CORE)
            .chain(files)
            .enumerate()
            .map(|(i, source)| (format!("file:///{i}-root.tdl"), source.to_string()))
            .collect();
        let analyses = analyze_sources(&sources);
        for analysis in &analyses {
            assert!(analysis.diagnostics.is_empty(), "{:?}", analysis.diagnostics);
        }
        check_source_binding(&analyses)
    }

    #[test]
    fn cycle_reports_only_the_closing_edge_when_bindings_are_valid() {
        let app =
            "schema App {\n depends_on Middle\n}\nholon Child {\n type Base\n extends Child\n}\n";
        let cycle = MIDDLE.replace("depends_on Core", "depends_on Core\n depends_on App");
        let findings = check(&[&cycle, app]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        let finding = &findings[0];
        assert_eq!(finding.code, "SOURCE_DEPENDENCY_CYCLE");
        assert_eq!(finding.message, "App -> Middle -> App");
        assert_eq!(finding.uri, "file:///1-root.tdl");
        assert_eq!((finding.range.start.line, finding.range.start.character), (2, 12));
    }

    #[test]
    fn self_dependency_does_not_suppress_binding_errors() {
        let source = "schema App {\n depends_on App\n depends_on Core\n depends_on Missing\n}";
        let findings = check(&[source]);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_DEPENDENCY_CYCLE");
        assert_eq!(findings[0].message, "App -> App");
        assert_eq!(findings[1].code, "SOURCE_UNRESOLVED_REFERENCE");
    }

    #[test]
    fn three_schema_cycle_is_reported_once() {
        let middle = MIDDLE.replace("depends_on Core", "depends_on Third");
        let third = "schema Third {\n depends_on Core\n depends_on App\n}";
        let findings = check(&[APP, &middle, third]);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_MISSING_DIRECT_DEPENDENCY");
        assert_eq!(findings[1].code, "SOURCE_DEPENDENCY_CYCLE");
        assert_eq!(findings[1].message, "App -> Middle -> Third -> App");
        assert_eq!(findings[1].uri, "file:///3-root.tdl");
    }

    #[test]
    fn authored_predecessor_is_rejected_on_every_declaration_form() {
        for (header, line) in [
            ("schema S {", 0),
            ("schema S\nholon H {\n type T", 1),
            ("schema S\ninstance I {\n type T", 1),
        ] {
            let source = format!("{header}\n relationships {{\n  Predecessor -> Old\n }}\n}}");
            let sources = BTreeMap::from([("example.tdl".into(), source)]);
            let analyses = analyze_sources(&sources);
            let diagnostics = &analyses[0].diagnostics;
            assert_eq!(diagnostics.len(), 1, "{header}: {diagnostics:?}");
            assert_eq!(diagnostics[0].code, "TDL_LOWERING");
            assert!(diagnostics[0].message.contains("must not author Predecessor"));
            assert_eq!(diagnostics[0].range.start.line, line);
            assert!(diagnostics[0].range.start < diagnostics[0].range.end);
        }
    }

    #[test]
    fn transitive_type_binds_but_components_and_rules_need_a_direct_edge() {
        let members = "schema App
holon Child {
 type Schema.HolonType
}
instance Rule {
 type Base
 rule_of App
 relationships {
  Constraints -> Schema.HolonType
 }
}";
        let instances = "schema App\ninstance Example {\n type Schema.HolonType\n}\n";
        let findings = check(&[MIDDLE, APP, members, instances]);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings.iter().all(|f| f.code == "SOURCE_MISSING_DIRECT_DEPENDENCY"));
        assert!(findings[0].message.contains("`Child` DescribedBy"));
        assert!(findings[1].message.contains("`Rule` Constraints"));
        let direct = APP.replace("depends_on Middle", "depends_on Middle\n depends_on Core");
        assert!(check(&[MIDDLE, &direct, members, instances]).is_empty());
    }

    #[test]
    fn outside_closure_is_distinct_from_unknown_keys_and_non_schema_dependencies() {
        let app = "schema App {
 depends_on Core
 depends_on Missing
 depends_on Base
}
instance Example {
 type Base
 relationships {
  ValidationBindings -> Unknown
 }
}";
        let findings = check(&[MIDDLE, app]);
        assert_eq!(
            findings.iter().map(|f| f.code).collect::<Vec<_>>(),
            [
                "SOURCE_UNRESOLVED_REFERENCE",
                "SOURCE_UNRESOLVED_REFERENCE",
                "SOURCE_REFERENCE_OUTSIDE_CLOSURE",
                "SOURCE_UNRESOLVED_REFERENCE",
            ]
        );
    }

    #[test]
    fn context_is_skipped_without_shifting_the_quoted_key_range() {
        let source = "schema Core
instance Example {
 type Schema.HolonType
 relationships {
  Links -> [loading_space, \"loading_space\"]
 }
}";
        let findings = check(&[source]);
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding.code, "SOURCE_UNRESOLVED_REFERENCE");
        assert_eq!(finding.range.start.line, 4);
        assert_eq!(finding.range.start.character, 27);
        assert!(finding.message.contains("`Example` Links -> `loading_space`"));
    }

    #[test]
    fn ownership_requires_a_defined_schema_but_no_direct_edge() {
        let rule = "schema App\ninstance Rule {\n type Schema.HolonType\n rule_of Core\n}";
        assert!(check(&[MIDDLE, APP, rule]).is_empty());
        let broken = rule.replace("rule_of Core", "rule_of Missing");
        let findings = check(&[MIDDLE, APP, &broken]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_UNRESOLVED_REFERENCE");
        assert!(findings[0].message.contains("`Rule` RuleOf -> `Missing`"));
    }

    #[test]
    fn rule_owner_controls_both_ends_of_binding() {
        let reader = "schema Core
instance Reader {
 type Schema.HolonType
 relationships {
  Links -> R
 }
}";
        let rules = "schema App
holon Old {
 type Base
}
instance R {
 type Schema.HolonType
 rule_of Core
 relationships {
  Links -> Old
 }
}";
        let findings = check(&[MIDDLE, APP, reader, rules]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_REFERENCE_OUTSIDE_CLOSURE");
        assert!(findings[0].message.contains("`R` Links -> `Old`"));
        assert!(findings[0].message.contains("closure of `Core`"));
    }

    #[test]
    fn direct_dependency_is_required_from_the_rule_owner() {
        let rule = "schema Middle\ninstance R {\n type Schema.HolonType\n rule_of App\n}";
        let findings = check(&[MIDDLE, APP, rule]);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_MISSING_DIRECT_DEPENDENCY");
        assert!(findings[0].message.contains("Schema `App` must declare depends_on \"Core\""));
    }

    #[test]
    fn invalid_owners_are_reported_without_guessing_a_package() {
        let rules = "schema Middle
instance R {
 type Schema.HolonType
 rule_of Base
}
instance Conflicting {
 type Schema.HolonType
 relationships {
  RuleOf -> [Middle, Core]
 }
}";
        let findings = check(&[MIDDLE, rules]);
        assert_eq!(findings.len(), 3, "{findings:?}");
        assert_eq!(findings[0].code, "SOURCE_UNRESOLVED_REFERENCE");
        assert!(findings[0].message.contains("`R` RuleOf -> `Base`: expected a defined Schema"));
        assert!(findings[1..].iter().all(|f| f.code == "SOURCE_MULTIPLE_OWNERS"));
    }

    #[test]
    fn rendered_locations_are_one_based_and_sorted_numerically() {
        let uri = "file:///example.tdl".to_owned();
        let sources = BTreeMap::from([(
            uri.clone(),
            format!("{CORE}instance Example {{\n type Missing\n}}\n\ninstance Another {{\n type Unknown\n}}"),
        )]);
        let paths = BTreeMap::from([(uri, PathBuf::from("example.tdl"))]);
        let lines = render_diagnostics(&analyze_sources(&sources), &paths);
        assert_eq!(lines, [
            "example.tdl:6:7 SOURCE_UNRESOLVED_REFERENCE `Example` DescribedBy -> `Missing`: no definition in source corpus",
            "example.tdl:10:7 SOURCE_UNRESOLVED_REFERENCE `Another` DescribedBy -> `Unknown`: no definition in source corpus",
        ]);
    }

    #[test]
    fn duplicate_keys_stop_verification_before_cascading_binding_errors() {
        let sources = BTreeMap::from([
            ("core.tdl".into(), CORE.into()),
            ("middle.tdl".into(), MIDDLE.into()),
            ("app.tdl".into(), format!("{APP}holon Base {{\n type Base\n}}")),
        ]);
        let analyses = analyze_sources(&sources);
        let paths = sources.keys().map(|uri| (uri.clone(), PathBuf::from(uri))).collect();
        let diagnostics = render_diagnostics(&analyses, &paths);
        assert_eq!(diagnostics.len(), 2);
        assert!(diagnostics.iter().all(|d| d.contains("TDL_DUPLICATE_KEY")));
    }
}
