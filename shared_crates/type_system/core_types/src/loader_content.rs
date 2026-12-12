use serde::{Deserialize, Serialize};

/// Raw file contents as seen by the loader client.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
pub struct FileData {
    pub filename: String,
    pub raw_contents: String,
}

/// A full loader invocation: the generated JSON import files to load.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
pub struct ContentSet {
    pub files_to_load: Vec<FileData>,
}

/// Context discriminator carried by a LoaderHolonReference targeting the destination Space.
pub const LOADING_SPACE_CONTEXT: &str = "loading_space";

/// Descriptor-key positions in the loader format cannot carry contextual targets.
/// This includes the loader equivalents of TDL's `type` (DescribedBy), `depends_on`
/// (DependsOn), implicit schema membership (ComponentOf), and `rule_of` (RuleOf).
/// Treating those schema references as keyed also preserves them when decompiling
/// relationship records back into clauses. Ordinary endpoints are validated at Commit.
pub fn loader_relationship_requires_key(name: &str) -> bool {
    matches!(
        name,
        "DescribedBy"
            | "Extends"
            | "DependsOn"
            | "ComponentOf"
            | "SourceType"
            | "TargetType"
            | "HasInverse"
            | "InverseOf"
            | "ValueType"
            | "InstanceKeyRule"
            | "RuleOf"
            | "Variants"
            | "VariantOf"
            | "InstanceProperties"
            | "InstanceRelationships"
    )
}
