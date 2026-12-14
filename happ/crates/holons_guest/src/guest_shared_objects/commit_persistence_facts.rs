use std::collections::HashMap;

use crate::persistence_layer::PublishedVersions;
use core_types::{HolonError, VersionMetadata};
use holons_core::{descriptors::TargetBinding, HolonReference};
use integrity_core_types::{LocalId, RelationshipName};

/// Facts returned by node publications in this Commit attempt.
#[derive(Default)]
pub(super) struct CommitPublications {
    versions: HashMap<LocalId, VersionMetadata>,
}

impl CommitPublications {
    pub(super) fn record(&mut self, metadata: VersionMetadata) {
        self.versions.insert(metadata.version_id.clone(), metadata);
    }

    /// Returns the lineage root reported by storage when this version was published.
    pub(super) fn root_of(&self, id: &LocalId) -> Option<LocalId> {
        self.versions.get(id).map(|metadata| metadata.lineage_root().into_local_id())
    }
}

impl PublishedVersions for CommitPublications {
    fn contains(&self, id: &LocalId) -> bool {
        self.versions.contains_key(id)
    }
}

/// Resolves physical SmartLink targets using publication facts and exact-version root reads.
/// Resolving before constructing the link keeps storage descriptor-agnostic and anchors
/// lineage-bound links at the root even when the referenced version is a successor.
pub(super) struct LineageRoots<'a> {
    publications: &'a CommitPublications,
    read_roots: HashMap<LocalId, LocalId>,
}

impl<'a> LineageRoots<'a> {
    pub(super) fn new(publications: &'a CommitPublications) -> Self {
        Self { publications, read_roots: HashMap::new() }
    }

    /// Keep exact saved root reads from preflight when Pass 1 adds publication facts.
    pub(super) fn with_publications(self, publications: &CommitPublications) -> LineageRoots<'_> {
        LineageRoots { publications, read_roots: self.read_roots }
    }

    /// Counts avoided lineage reads and memoizes only successfully resolved roots.
    pub(super) fn materialize(
        &mut self,
        id: &LocalId,
        binding: TargetBinding,
        skip_count: &mut usize,
        read_root: impl FnOnce(&LocalId) -> Result<LocalId, HolonError>,
    ) -> Result<LocalId, HolonError> {
        if binding == TargetBinding::Version {
            return Ok(id.clone());
        }
        if let Some(root) =
            self.publications.root_of(id).or_else(|| self.read_roots.get(id).cloned())
        {
            *skip_count += 1;
            return Ok(root);
        }

        let root = read_root(id)?;
        self.read_roots.insert(id.clone(), root.clone());
        Ok(root)
    }
}

/// Relationship resolution shared by sources with the same exact descriptor handle.
#[derive(Default)]
pub(super) struct RelationshipDescriptorFacts {
    entries: HashMap<(HolonReference, RelationshipName), RelationshipDescriptorEntry>,
}

impl RelationshipDescriptorFacts {
    pub(super) fn for_relationship(
        &mut self,
        descriptor: &HolonReference,
        name: &RelationshipName,
    ) -> &mut RelationshipDescriptorEntry {
        self.entries.entry((descriptor.clone(), name.clone())).or_default()
    }
}

/// Each slot is filled at its own resolution site, after successful resolution.
#[derive(Default)]
pub(super) struct RelationshipDescriptorEntry {
    pub(super) inverse_name: Option<RelationshipName>,
    pub(super) bindings: Option<(TargetBinding, TargetBinding)>,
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

        assert!(publications.contains(&root));
        assert_eq!(publications.root_of(&root), Some(root));
    }

    #[test]
    fn published_successor_does_not_mark_existing_root_as_published() {
        let existing_root = LocalId(vec![1]);
        let successor = LocalId(vec![2]);
        let mut publications = CommitPublications::default();
        publications
            .record(VersionMetadata::derived(successor.clone(), LineageId(existing_root.clone())));

        assert!(publications.contains(&successor));
        assert!(!publications.contains(&existing_root));
        assert_eq!(publications.root_of(&successor), Some(existing_root.clone()));
        assert_eq!(publications.root_of(&existing_root), None);
    }

    #[test]
    fn lineage_binding_reuses_published_roots_and_successors() -> Result<(), HolonError> {
        let new_root = LocalId(vec![1]);
        let successor = LocalId(vec![2]);
        let existing_root = LocalId(vec![3]);
        let mut publications = CommitPublications::default();
        publications.record(VersionMetadata::root(new_root.clone()));
        publications
            .record(VersionMetadata::derived(successor.clone(), LineageId(existing_root.clone())));
        let mut roots = LineageRoots::new(&publications);
        let mut skips = 0;

        for (id, expected) in [(&new_root, &new_root), (&successor, &existing_root)] {
            let root = roots.materialize(id, TargetBinding::Lineage, &mut skips, |_| {
                panic!("published versions should use their publication metadata")
            })?;
            assert_eq!(&root, expected);
        }
        assert_eq!(skips, 2);
        Ok(())
    }

    #[test]
    fn lineage_binding_reads_once_per_exact_version() -> Result<(), HolonError> {
        let first = LocalId(vec![1]);
        let second = LocalId(vec![2]);
        let root = LocalId(vec![3]);
        let publications = CommitPublications::default();
        let mut roots = LineageRoots::new(&publications);
        let mut skips = 0;
        let mut reads = Vec::new();

        for id in [&first, &first, &second, &second] {
            let result = roots.materialize(id, TargetBinding::Lineage, &mut skips, |read_id| {
                reads.push(read_id.clone());
                Ok(root.clone())
            })?;
            assert_eq!(result, root);
        }
        assert_eq!(reads, vec![first, second]);
        assert_eq!(skips, 2);
        Ok(())
    }

    #[test]
    fn failed_lineage_reads_are_retried() -> Result<(), HolonError> {
        let version = LocalId(vec![1]);
        let root = LocalId(vec![2]);
        let publications = CommitPublications::default();
        let mut roots = LineageRoots::new(&publications);
        let mut skips = 0;
        let error = HolonError::HolonNotFound(version.to_string());

        let result =
            roots.materialize(&version, TargetBinding::Lineage, &mut skips, |_| Err(error.clone()));
        assert_eq!(result.unwrap_err(), error);
        let result =
            roots.materialize(&version, TargetBinding::Lineage, &mut skips, |read_id| {
                assert_eq!(read_id, &version);
                Ok(root.clone())
            })?;
        assert_eq!(result, root);
        assert_eq!(skips, 0);
        Ok(())
    }

    #[test]
    fn version_binding_preserves_exact_id_without_counting_a_skip() -> Result<(), HolonError> {
        let version = LocalId(vec![1]);
        let root = LocalId(vec![2]);
        let mut publications = CommitPublications::default();
        publications.record(VersionMetadata::derived(version.clone(), LineageId(root)));
        let mut roots = LineageRoots::new(&publications);
        let mut skips = 0;

        let result = roots.materialize(&version, TargetBinding::Version, &mut skips, |_| {
            panic!("version bindings should never read a root")
        })?;
        assert_eq!(result, version);
        assert_eq!(skips, 0);
        Ok(())
    }
}
