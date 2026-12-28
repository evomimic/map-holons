//! Assessment-scoped structural evidence shared by exact definition identity.
use core_types::HolonError;
use holons_core::{
    core_shared_objects::{read_observations::record_derivation, transactions::TransactionContext},
    descriptors::{
        resolve_relationship_endpoints, DescriptorKindSemantics, EndpointResolution,
        PreparedEndpoint, PreparedRelationshipEndpoints, RelationshipEndpoint,
    },
    reference_layer::assert_reference_transaction_compatible,
    DefinitionIdentity, ExtendsLineageDiagnosis, HolonReference,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::Arc,
};

const STRUCTURAL_RESOLUTIONS: &str = "structural_endpoint_resolutions";

type Memoized<T> = Result<Arc<T>, HolonError>;

/// Memoizes diagnoses and authored relationship endpoints, including required-read failures, for one unchanged assessment.
/// It owns no descriptor acquisition or validation acceptance policy.
pub(crate) struct StructuralDiagnoses {
    context: Arc<TransactionContext>,
    sealed: Cell<bool>,
    entries: RefCell<HashMap<DefinitionIdentity, Memoized<ExtendsLineageDiagnosis>>>,
    endpoints:
        RefCell<HashMap<(DefinitionIdentity, RelationshipEndpoint), Memoized<EndpointResolution>>>,
    classified: RefCell<HashMap<DefinitionIdentity, Memoized<PreparedRelationshipEndpoints>>>,
}
impl StructuralDiagnoses {
    /// Opens a structural evidence scope for the active transaction.
    pub fn new(context: &Arc<TransactionContext>) -> Self {
        Self {
            context: Arc::clone(context),
            sealed: Cell::new(false),
            entries: RefCell::new(HashMap::new()),
            endpoints: RefCell::new(HashMap::new()),
            classified: RefCell::new(HashMap::new()),
        }
    }
    /// Prevents evaluation from silently discovering undeclared structural demand.
    pub fn seal(&self) {
        self.sealed.set(true);
    }
    /// Resolves the exact definition identity without acquiring a descriptor product.
    pub fn identity(&self, reference: &HolonReference) -> Result<DefinitionIdentity, HolonError> {
        DefinitionIdentity::for_reference(reference, &self.context)
    }
    /// Looks up exact structural evidence without triggering diagnosis.
    pub fn existing(
        &self,
        reference: &HolonReference,
    ) -> Result<Option<Arc<ExtendsLineageDiagnosis>>, HolonError> {
        let identity = self.identity(reference)?;
        self.entries.borrow().get(&identity).cloned().transpose()
    }
    /// Shares the first diagnosis or required-read error for this exact definition.
    pub fn get(
        &self,
        reference: &HolonReference,
    ) -> Result<Arc<ExtendsLineageDiagnosis>, HolonError> {
        self.diagnose(&self.identity(reference)?, reference).0
    }

    /// Diagnoses an already identified definition, and states whether an entry was reused.
    /// `identity` must be the identity of `reference` in this assessment's transaction.
    fn diagnose(
        &self,
        identity: &DefinitionIdentity,
        reference: &HolonReference,
    ) -> (Memoized<ExtendsLineageDiagnosis>, bool) {
        if let Some(diagnosis) = self.entries.borrow().get(identity) {
            return (diagnosis.clone(), true);
        }
        if self.sealed.get() {
            let error = HolonError::InvalidState(format!(
                "Missing structural diagnosis for {} (assessment consumer)",
                reference.reference_id_string()
            ));
            return (Err(error), false);
        }
        let definition = identity.definition_reference(&self.context, reference);
        let diagnosis = ExtendsLineageDiagnosis::assess(&definition).map(Arc::new);
        self.entries.borrow_mut().insert(identity.clone(), diagnosis.clone());
        (diagnosis, false)
    }

    /// Prepares the authored source that navigation needs. This establishes no other
    /// structural fact about the relationship.
    pub fn prepare_navigation_source(
        &self,
        member: &HolonReference,
    ) -> Result<Arc<EndpointResolution>, HolonError> {
        let [source] = self.prepare_endpoints(
            member,
            [RelationshipEndpoint::Source],
            "navigation_endpoint_resolutions",
        )?;
        Ok(source)
    }

    /// Prepares both authored endpoints of a declared member, in source, target order.
    /// A declaration that navigation already resolved is reused.
    pub fn prepare_structural_endpoints(
        &self,
        member: &HolonReference,
    ) -> Result<[Arc<EndpointResolution>; 2], HolonError> {
        self.prepare_endpoints(member, RelationshipEndpoint::ALL, STRUCTURAL_RESOLUTIONS)
    }

    /// Shares the structural classification of a relationship's authored endpoints.
    /// The facts remain readable after sealing for every consumer of an endpoint. Before
    /// sealing, a relationship without earlier preparation is resolved here.
    pub fn relationship_endpoints(
        &self,
        member: &HolonReference,
    ) -> Result<Arc<PreparedRelationshipEndpoints>, HolonError> {
        let identity = self.identity(member)?;
        if let Some(prepared) = self.classified.borrow().get(&identity) {
            return prepared.clone();
        }
        if self.sealed.get() {
            return Err(HolonError::InvalidState(format!(
                "Missing classified endpoints for {} (assessment consumer)",
                member.reference_id_string()
            )));
        }
        let prepared = self.classify_endpoints(&identity, member).map(Arc::new);
        self.classified.borrow_mut().insert(identity, prepared.clone());
        prepared
    }

    fn classify_endpoints(
        &self,
        identity: &DefinitionIdentity,
        member: &HolonReference,
    ) -> Result<PreparedRelationshipEndpoints, HolonError> {
        let kinds = DescriptorKindSemantics::new(&self.context);
        let classify = |end| {
            let known = self.endpoints.borrow().get(&(identity.clone(), end)).cloned();
            let resolution = match known {
                Some(resolution) => resolution?,
                None => {
                    let [resolution] =
                        self.prepare_endpoints(member, [end], STRUCTURAL_RESOLUTIONS)?;
                    resolution
                }
            };
            PreparedEndpoint::classify(&resolution, &kinds, |target| {
                // The declaration already carries its identity; only its transaction is checked.
                assert_reference_transaction_compatible(&target.reference, &self.context)?;
                record_derivation("endpoint_classifications", 1);
                let (diagnosis, reused) = self.diagnose(&target.identity, &target.reference);
                if reused {
                    record_derivation("endpoint_diagnosis_reuses", 1);
                }
                diagnosis
            })
        };
        Ok(PreparedRelationshipEndpoints {
            source: classify(RelationshipEndpoint::Source)?,
            target: classify(RelationshipEndpoint::Target)?,
        })
    }

    /// Resolves the endpoints not yet known from one request, attributing them to the
    /// consumer that caused it. Endpoints already known are counted as reuse.
    fn prepare_endpoints<const N: usize>(
        &self,
        member: &HolonReference,
        endpoints: [RelationshipEndpoint; N],
        consumer: &'static str,
    ) -> Result<[Arc<EndpointResolution>; N], HolonError> {
        let identity = self.identity(member)?;
        let known = |end| self.endpoints.borrow().get(&(identity.clone(), end)).cloned();
        let missing: Vec<_> = endpoints.into_iter().filter(|end| known(*end).is_none()).collect();
        record_derivation("endpoint_declaration_reuses", N - missing.len());
        if !missing.is_empty() {
            if self.sealed.get() {
                return Err(HolonError::InvalidState(format!(
                    "Missing {missing:?} endpoints for {} (assessment consumer)",
                    member.reference_id_string()
                )));
            }
            record_derivation(consumer, missing.len());
            let definition = identity.definition_reference(&self.context, member);
            // One failed request leaves every endpoint it covered unestablished.
            let resolved = resolve_relationship_endpoints(&definition, &missing);
            let mut entries = self.endpoints.borrow_mut();
            let mut insert = |end, entry| entries.insert((identity.clone(), end), entry);
            match resolved {
                Ok(resolutions) => {
                    for (end, resolution) in missing.into_iter().zip(resolutions) {
                        insert(end, Ok(Arc::new(resolution)));
                    }
                }
                Err(error) => {
                    for end in missing {
                        insert(end, Err(error.clone()));
                    }
                }
            }
        }
        let resolutions = endpoints
            .into_iter()
            .map(|end| known(end).expect("endpoint was just prepared"))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(resolutions.try_into().expect("one resolution per requested endpoint"))
    }
}
