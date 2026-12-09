use std::collections::HashMap;

use core_types::VersionMetadata;
use integrity_core_types::LocalId;

/// Facts returned by node publications in this Commit attempt.
#[derive(Default)]
pub(super) struct CommitPublications {
    versions: HashMap<LocalId, VersionMetadata>,
}

impl CommitPublications {
    pub(super) fn record(&mut self, metadata: VersionMetadata) {
        self.versions.insert(metadata.version_id.clone(), metadata);
    }

    /// Checks whether this attempt published the exact version.
    #[allow(dead_code)] // Used when Pass 2 begins skipping bucket reads.
    pub(super) fn is_published_this_attempt(&self, id: &LocalId) -> bool {
        self.versions.contains_key(id)
    }

    /// Returns the lineage root reported by storage when this version was published.
    #[allow(dead_code)] // Used when Pass 2 begins reusing published roots.
    pub(super) fn root_of(&self, id: &LocalId) -> Option<LocalId> {
        self.versions.get(id).map(|metadata| metadata.lineage_root().into_local_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::LineageId;

    #[test]
    fn published_root_resolves_to_itself() {
        let root = LocalId(vec![1]);
        let mut publications = CommitPublications::default();
        publications.record(VersionMetadata::root(root.clone()));

        assert!(publications.is_published_this_attempt(&root));
        assert_eq!(publications.root_of(&root), Some(root));
    }

    #[test]
    fn published_successor_does_not_mark_existing_root_as_published() {
        let existing_root = LocalId(vec![1]);
        let successor = LocalId(vec![2]);
        let mut publications = CommitPublications::default();
        publications
            .record(VersionMetadata::derived(successor.clone(), LineageId(existing_root.clone())));

        assert!(publications.is_published_this_attempt(&successor));
        assert_eq!(publications.root_of(&successor), Some(existing_root.clone()));
        assert!(!publications.is_published_this_attempt(&existing_root));
        assert_eq!(publications.root_of(&existing_root), None);
    }
}
