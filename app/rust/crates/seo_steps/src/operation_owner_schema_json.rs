//! Strict owner-local DTO codec and structural attestations for pure SEO operations.
//!
//! The module does not authorize a provider effect, open a database, or install
//! a Temporal route. The separately deployed owner must validate scope and
//! provenance before it calls this deterministic dispatch.

use std::collections::BTreeMap;
use std::convert::Infallible;

use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
use operation_protocol::{
    ArtifactSchema, Operation, OperationContract, OperationRef, OwnerDtoDescriptorFormatV3,
    OwnerDtoDescriptorV3, OwnerOperationSchemaV3, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3,
    PortId, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES, OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use serde::{de::DeserializeOwned, Serialize};

use editorial_core::cms_review_contracts::{CheckCmsReviewDecision, CmsDecisionCheckInputV1};
use editorial_core::operation_owner_schema_json::{cms_review_owner_schemas, decode_cms_port};

use crate::design_spec::ValidateDesignSiteSpec;
#[cfg(test)]
use crate::editorial_effect_contracts::{
    EditorialEffectFailureV1, GenerateEditorialDraft, SubmitManualEditorialDraft,
    SubmitManualEditorialDraftInputV1,
};
use crate::monitoring_projection::{
    AnalyticsProjectionSelectionV1, CruxProjectionSelectionV1, HttpProbeProjectionSelectionV1,
    PageSpeedProjectionSelectionV1, ProjectAnalytics, ProjectCrux, ProjectHttpProbe,
    ProjectPageSpeed, ProjectSearchConsole, SearchConsoleProjectionSelectionV1,
};
use crate::monitoring_series::{
    validate_complete_page, CompareMonitoringPages, CompareMonitoringSeries,
    MonitoringPageAssessmentV1, MonitoringPageCompareInputV1, MonitoringSeriesFailureV1,
};
use crate::owner_pure_operations::{
    AssembleEditorialDraft, AssessEditorialContentContract, AssessEditorialDraftQuality,
    AssessEditorialPageAdmissibility, BuildInformationArchitecture, BuildSeoOpportunities,
    ExtractProceduralRules, NormalizeEditorialDraft, NormalizeSerpQueries, OwnerPureOperation,
    PrepareOpportunityInput, RecommendInternalLinks, RedactEditorialPii,
};
use crate::quality_audit::{AuditBrowserQuality, AuditTechnicalQuality};
use google_contracts::{
    AnalyticsReportObservationV1, CruxObservationV1, PageSpeedObservationV1,
    SearchPerformanceObservationV1,
};
use planning_contracts::monitoring::{
    MonitoringEvidenceBasisV1, MonitoringFailureV1, MonitoringObservationPageV1,
    MonitoringPersistRequestV1,
};
use web_fetch_contracts::availability::AvailabilityObservationV1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeoStepsPureWireError {
    UnknownOperation,
    /// Only the bounded diagnostic crosses the public Temporal failure boundary.
    DiagnosedFailure {
        operation: OperationRef,
        failure_json: Vec<u8>,
        diagnostic: OwnerFailureDiagnosticV1,
    },
    InputTooLarge,
    InvalidInput,
    InvalidOutput,
    OutputTooLarge,
    /// A real owner-defined, versioned Failure DTO; never a successful
    /// placeholder or a transient provider retry.
    DomainFailure {
        operation: OperationRef,
        failure_json: Vec<u8>,
    },
}

impl SeoStepsPureWireError {
    pub fn diagnostic(&self) -> Option<OwnerFailureDiagnosticV1> {
        match self {
            Self::DiagnosedFailure { diagnostic, .. } => Some(diagnostic.clone()),
            _ => None,
        }
    }
}

impl std::fmt::Display for SeoStepsPureWireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownOperation => "unknown SEO operation",
            Self::InvalidInput => "invalid SEO input",
            Self::InputTooLarge => "SEO input exceeds budget",
            Self::InvalidOutput => "invalid SEO output",
            Self::OutputTooLarge => "SEO output exceeds budget",
            Self::DiagnosedFailure { .. } | Self::DomainFailure { .. } => {
                "SEO domain rule rejected input"
            }
        })
    }
}

impl std::error::Error for SeoStepsPureWireError {}

type Schema = Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>;
type Evaluate = fn(&[u8]) -> Result<Vec<u8>, SeoStepsPureWireError>;

mod site_author;
pub use site_author::{
    execute_site_author_ports, preview_site_plan_changes, validate_site_author_ports,
};

type Ports = BTreeMap<PortId, Vec<u8>>;
type NamedOutput = Result<(&'static str, Vec<u8>), SeoStepsPureWireError>;
type ExecuteNamed = fn(&OperationRef, &Ports, &str) -> NamedOutput;
type ValidateAvailable = fn(&Ports, &str) -> Result<(), SeoStepsPureWireError>;

enum Dispatch {
    Single {
        evaluate: Evaluate,
        produced: bool,
    },
    External(ExecuteNamed),
    Deferred {
        validate: ValidateAvailable,
        execute: ExecuteNamed,
    },
    // Projections also need the verified identity of the observation.
    Projection,
}

pub struct Registration {
    pub contract: OperationContract,
    schema: fn() -> Schema,
    dispatch: Dispatch,
}

impl Registration {
    pub fn supports_produced(&self) -> bool {
        matches!(
            self.dispatch,
            Dispatch::Single { produced: true, .. }
                | Dispatch::Deferred { .. }
                | Dispatch::Projection
        )
    }

    pub fn has_named_ports(&self) -> bool {
        !matches!(self.dispatch, Dispatch::Single { .. })
    }

    pub fn validate_named(
        &self,
        inputs: &Ports,
        tenant: &str,
    ) -> Result<(), SeoStepsPureWireError> {
        match self.dispatch {
            Dispatch::External(execute) => {
                execute(&self.contract.reference, inputs, tenant).map(drop)
            }
            Dispatch::Deferred { validate, .. } => validate(inputs, tenant),
            _ => Err(SeoStepsPureWireError::InvalidInput),
        }
    }

    pub fn execute_named(&self, inputs: &Ports, tenant: &str) -> NamedOutput {
        match self.dispatch {
            Dispatch::External(execute) | Dispatch::Deferred { execute, .. } => {
                execute(&self.contract.reference, inputs, tenant)
            }
            _ => Err(SeoStepsPureWireError::InvalidInput),
        }
    }
}

fn named_ports<O: Operation>(schema: fn() -> Schema, dispatch: Dispatch) -> Registration {
    Registration {
        contract: O::contract(),
        schema,
        dispatch,
    }
}

fn publishing(operation: &OperationRef, ports: &Ports, _: &str) -> NamedOutput {
    execute_publishing_pure_ports(operation, ports)
}

fn leaf_schema<O: OwnerPureOperation>(failure: &str) -> Schema
where
    O::Input: schemars::JsonSchema,
    O::Output: schemars::JsonSchema,
    O::Failure: schemars::JsonSchema,
{
    owner_schema::<O>(descriptor::<O::Failure>(
        &ArtifactSchema {
            id: failure.into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)
}

// Bind the same Rust type to its contract, wire schema and evaluator.
macro_rules! leaf {
    ($op:ty, $failure:literal) => {
        leaf!($op, $failure, false)
    };
    ($op:ty, $failure:literal, $produced:literal) => {
        Registration {
            contract: <$op>::contract(),
            schema: || leaf_schema::<$op>($failure),
            dispatch: Dispatch::Single {
                evaluate: evaluate::<$op>,
                produced: $produced,
            },
        }
    };
    ($op:ty, infallible $id:literal, $revision:literal) => {
        Registration {
            contract: <$op>::contract(),
            schema: || {
                owner_schema::<$op>(OwnerDtoDescriptorV3 {
                    schema_id: $id.into(),
                    revision: $revision,
                    format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
                    descriptor_bytes: b"false".to_vec(),
                })
            },
            dispatch: Dispatch::Single {
                evaluate: evaluate_infallible::<$op>,
                produced: false,
            },
        }
    };
}

static OPERATIONS: std::sync::LazyLock<Vec<Registration>> = std::sync::LazyLock::new(|| {
    let mut entries = vec![
        leaf!(ValidateDesignSiteSpec, infallible "design.site_spec.failure", 2),
        leaf!(ExtractProceduralRules, infallible "seo_steps.infallible_failure", 1),
        leaf!(CompareMonitoringSeries, "monitoring.series.compare_failure"),
        leaf!(AuditTechnicalQuality, "quality.audit.failure"),
        leaf!(AuditBrowserQuality, "quality.audit.failure"),
        leaf!(NormalizeSerpQueries, "seo_steps.serp_normalize_failure"),
        leaf!(
            BuildSeoOpportunities,
            "seo_steps.opportunity_build_failure",
            true
        ),
        leaf!(
            PrepareOpportunityInput,
            "seo_steps.prepare_opportunity_input_failure",
            true
        ),
        leaf!(BuildInformationArchitecture, "planning.failure"),
        leaf!(RecommendInternalLinks, "planning.failure"),
        leaf!(RedactEditorialPii, "editorial.pii_redaction_failure"),
        leaf!(
            AssessEditorialContentContract,
            "editorial.contract_assessment_failure"
        ),
        leaf!(
            AssessEditorialDraftQuality,
            "editorial.quality_assessment_failure"
        ),
        leaf!(
            AssessEditorialPageAdmissibility,
            "editorial.page_admissibility_failure"
        ),
        leaf!(AssembleEditorialDraft, "editorial.draft_assembly_failure"),
        leaf!(
            NormalizeEditorialDraft,
            "editorial.draft_normalization_failure"
        ),
        named_ports::<CompareMonitoringPages>(
            monitoring_page_schema,
            Dispatch::Deferred {
                validate: validate_monitoring_page_ports,
                execute: |_, ports, tenant| {
                    Ok(("output", execute_monitoring_page_ports(ports, tenant)?))
                },
            },
        ),
        projection::<ProjectHttpProbe, HttpProbeProjectionSelectionV1, AvailabilityObservationV1>(),
        projection::<ProjectPageSpeed, PageSpeedProjectionSelectionV1, PageSpeedObservationV1>(),
        projection::<ProjectCrux, CruxProjectionSelectionV1, CruxObservationV1>(),
        projection::<
            ProjectSearchConsole,
            SearchConsoleProjectionSelectionV1,
            SearchPerformanceObservationV1,
        >(),
        projection::<ProjectAnalytics, AnalyticsProjectionSelectionV1, AnalyticsReportObservationV1>(
        ),
        named_ports::<ReconcileSite>(
            site_reconcile_schema,
            Dispatch::External(|_, ports, _| Ok(("changes", execute_site_reconcile_ports(ports)?))),
        ),
        site_author::registration(),
        named_ports::<ValidatePublishingPreview>(
            || owner_schema::<ValidatePublishingPreview>(publishing_failure_schema()?),
            Dispatch::External(publishing),
        ),
        named_ports::<DetectPublishingRebuildImpact>(
            publishing_rebuild_schema,
            Dispatch::External(publishing),
        ),
        named_ports::<CheckCmsReviewDecision>(
            || {
                cms_review_owner_schemas()?
                    .remove(&CheckCmsReviewDecision::contract().reference)
                    .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)
            },
            Dispatch::External(|_, ports, _| {
                Ok(("decision", execute_cms_decision_check_ports(ports)?))
            }),
        ),
    ];
    // Keep duplicates visible to ContractCatalog::register_contract at startup.
    entries.sort_by(|a, b| a.contract.reference.cmp(&b.contract.reference));
    entries
});

pub fn registration(operation: &OperationRef) -> Option<&'static Registration> {
    OPERATIONS
        .binary_search_by(|entry| entry.contract.reference.cmp(operation))
        .ok()
        .map(|index| &OPERATIONS[index])
}

fn projection<O: Operation, S: schemars::JsonSchema, I: schemars::JsonSchema>() -> Registration {
    named_ports::<O>(projection_schema::<O, S, I>, Dispatch::Projection)
}

pub(crate) fn contracts() -> impl Iterator<Item = OperationContract> {
    OPERATIONS.iter().map(|entry| entry.contract.clone())
}

pub fn validate_seo_steps_pure_input(
    operation: &OperationRef,
    payload: &[u8],
) -> Result<(), SeoStepsPureWireError> {
    // Evaluating the deterministic pure business rule here additionally
    // rejects semantic domain failures and oversized outputs *before* the
    // parent starts a Child. It never reads provider, SQL, or Temporal state.
    execute_seo_steps_pure(operation, payload).map(|_| ())
}

pub fn execute_seo_steps_pure(
    operation: &OperationRef,
    payload: &[u8],
) -> Result<Vec<u8>, SeoStepsPureWireError> {
    if payload.len() > DAG_MAX_INPUT_BYTES {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    let entry = registration(operation).ok_or(SeoStepsPureWireError::UnknownOperation)?;
    let Dispatch::Single { evaluate, .. } = entry.dispatch else {
        return Err(SeoStepsPureWireError::InvalidInput);
    };
    evaluate(payload)
}

fn evaluate_infallible<O>(payload: &[u8]) -> Result<Vec<u8>, SeoStepsPureWireError>
where
    O: OwnerPureOperation<Failure = Infallible>,
    O::Input: DeserializeOwned,
    O::Output: Serialize,
{
    let input: O::Input =
        serde_json::from_slice(payload).map_err(|_| SeoStepsPureWireError::InvalidInput)?;
    let output = match O::evaluate(&input) {
        Ok(output) => output,
        Err(never) => match never {},
    };
    serialize_output(&output)
}

fn evaluate<O: OwnerPureOperation>(payload: &[u8]) -> Result<Vec<u8>, SeoStepsPureWireError>
where
    O::Input: DeserializeOwned,
    O::Output: Serialize,
    O::Failure: Serialize,
{
    let input: O::Input =
        serde_json::from_slice(payload).map_err(|_| SeoStepsPureWireError::InvalidInput)?;
    let output = O::evaluate(&input).map_err(|failure| {
        serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
            SeoStepsPureWireError::DomainFailure {
                operation: O::contract().reference,
                failure_json,
            }
        })
    })?;
    serialize_output(&output)
}

fn serialize_output<T: Serialize>(output: &T) -> Result<Vec<u8>, SeoStepsPureWireError> {
    let bytes = serde_json::to_vec(output).map_err(|_| SeoStepsPureWireError::InvalidOutput)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(SeoStepsPureWireError::OutputTooLarge);
    }
    Ok(bytes)
}

use crate::owner_pure_operations::{IaBuildOutputV1, LinkPlanOutputV1};
#[cfg(test)]
use crate::site_plan_author::AuthorSitePlan;
use crate::site_reconcile_operation::{
    CommitSitePlan, ReconcileSite, SiteChangesV1, SitePlanCommitFailureV1, SiteReconcileFailureV1,
    SiteReconcileInputV1, SiteSnapshotV1,
};
use operation_protocol::owner_schema_json::{descriptor, owner_schema, WireRole};

use crate::publishing_operations::{DetectPublishingRebuildImpact, ValidatePublishingPreview};
use editorial_core::publishing_contracts::{
    PublishingArtifactLineageV1, PublishingFailureV1, PublishingRebuildInputV1,
    PublishingSourceChangeV1, ReleaseArtifactV1,
};

/// Exact semantic ports are decoded independently. No wrapper artifact type.
pub fn execute_publishing_pure_ports(
    operation: &OperationRef,
    ports: &BTreeMap<PortId, Vec<u8>>,
) -> Result<(&'static str, Vec<u8>), SeoStepsPureWireError> {
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    fn decode<T: DeserializeOwned>(
        ports: &BTreeMap<PortId, Vec<u8>>,
        name: &str,
    ) -> Result<T, SeoStepsPureWireError> {
        decode_cms_port(
            ports
                .get(&PortId::from(name))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
        .map_err(|_| SeoStepsPureWireError::InvalidInput)
    }
    let failure = |failure: PublishingFailureV1| {
        serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
            SeoStepsPureWireError::DomainFailure {
                operation: operation.clone(),
                failure_json,
            }
        })
    };
    if operation == &ValidatePublishingPreview::contract().reference && ports.len() == 1 {
        let input: ReleaseArtifactV1 = decode(ports, "artifact")?;
        let output = ValidatePublishingPreview::evaluate(&input).map_err(failure)?;
        return Ok(("assessment", serialize_output(&output)?));
    }
    if operation == &DetectPublishingRebuildImpact::contract().reference && ports.len() == 2 {
        let input = PublishingRebuildInputV1 {
            change: decode(ports, "change")?,
            lineage: decode(ports, "lineage")?,
        };
        let output = DetectPublishingRebuildImpact::evaluate(&input).map_err(failure)?;
        return Ok(("impact", serialize_output(&output)?));
    }
    Err(SeoStepsPureWireError::InvalidInput)
}

fn publishing_failure_schema() -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3> {
    descriptor::<PublishingFailureV1>(
        &ArtifactSchema {
            id: "publishing.failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )
}

fn publishing_rebuild_schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    use editorial_core::publishing_contracts::PublishingRebuildImpactV1;
    let contract = DetectPublishingRebuildImpact::contract();
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            (
                "change".into(),
                descriptor::<PublishingSourceChangeV1>(
                    &contract.inputs[&PortId::from("change")],
                    WireRole::DeserializeInput,
                )?,
            ),
            (
                "lineage".into(),
                descriptor::<PublishingArtifactLineageV1>(
                    &contract.inputs[&PortId::from("lineage")],
                    WireRole::DeserializeInput,
                )?,
            ),
        ]),
        outputs: BTreeMap::from([(
            "impact".into(),
            descriptor::<PublishingRebuildImpactV1>(
                &contract.outputs[&PortId::from("impact")],
                WireRole::SerializeOutput,
            )?,
        )]),
        failure: publishing_failure_schema()?,
    }
    .seal(&contract)
}

/// The CMS check is a two-port pure evaluation, never a persisted decision.
pub fn execute_cms_decision_check_ports(
    ports: &BTreeMap<PortId, Vec<u8>>,
) -> Result<Vec<u8>, SeoStepsPureWireError> {
    if ports.len() != 2 {
        return Err(SeoStepsPureWireError::InvalidInput);
    }
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    let input = CmsDecisionCheckInputV1 {
        request: decode_cms_port(
            ports
                .get(&PortId::from("request"))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
        .map_err(|_| SeoStepsPureWireError::InvalidInput)?,
        decision: decode_cms_port(
            ports
                .get(&PortId::from("decision"))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
        .map_err(|_| SeoStepsPureWireError::InvalidInput)?,
    };
    let output = CheckCmsReviewDecision::evaluate(&input).map_err(|failure| {
        serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
            SeoStepsPureWireError::DomainFailure {
                operation: CheckCmsReviewDecision::contract().reference,
                failure_json,
            }
        })
    })?;
    serialize_output(&output)
}

/// Three independent artifact ports. The envelope exists only inside the
/// owner and is never registered as an additional artifact type.
pub fn execute_site_reconcile_ports(
    ports: &BTreeMap<PortId, Vec<u8>>,
) -> Result<Vec<u8>, SeoStepsPureWireError> {
    if ports.len() != 3 {
        return Err(SeoStepsPureWireError::InvalidInput);
    }
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    fn decode<T: DeserializeOwned>(
        ports: &BTreeMap<PortId, Vec<u8>>,
        name: &str,
    ) -> Result<T, SeoStepsPureWireError> {
        let bytes = ports
            .get(&PortId::from(name))
            .ok_or(SeoStepsPureWireError::InvalidInput)?;
        decode_cms_port(bytes).map_err(|_| SeoStepsPureWireError::InvalidInput)
    }
    let input = SiteReconcileInputV1 {
        tree: decode(ports, "tree")?,
        links: decode(ports, "links")?,
        current: decode(ports, "current")?,
    };
    let output = ReconcileSite::evaluate(&input).map_err(|failure| {
        serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
            SeoStepsPureWireError::DomainFailure {
                operation: ReconcileSite::contract().reference,
                failure_json,
            }
        })
    })?;
    serialize_output(&output)
}

fn monitoring_page_failure(failure: MonitoringSeriesFailureV1) -> SeoStepsPureWireError {
    serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
        SeoStepsPureWireError::DomainFailure {
            operation: CompareMonitoringPages::contract().reference,
            failure_json,
        }
    })
}

fn decode_monitoring_page(
    bytes: &[u8],
) -> Result<MonitoringObservationPageV1, SeoStepsPureWireError> {
    decode_cms_port(bytes).map_err(|_| SeoStepsPureWireError::InvalidInput)
}

/// External pages cannot assert a provider-confirmed basis. Produced
/// pages are evaluated only after independent owner History attestation.
pub fn validate_monitoring_page_ports(
    ports: &BTreeMap<PortId, Vec<u8>>,
    tenant: &str,
) -> Result<(), SeoStepsPureWireError> {
    let contract = CompareMonitoringPages::contract();
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    for (port, bytes) in ports {
        if !contract.inputs.contains_key(port) {
            return Err(SeoStepsPureWireError::InvalidInput);
        }
        let page = decode_monitoring_page(bytes)?;
        if page.request.scope.tenant_id != tenant
            || validate_complete_page(&page).map_err(monitoring_page_failure)?
                != MonitoringEvidenceBasisV1::CallerSupplied
        {
            return Err(monitoring_page_failure(
                MonitoringSeriesFailureV1::IncompatibleEvidence,
            ));
        }
    }
    if ports.len() == 2 {
        execute_monitoring_page_ports(ports, tenant)?;
    }
    Ok(())
}

pub fn execute_monitoring_page_ports(
    ports: &BTreeMap<PortId, Vec<u8>>,
    tenant: &str,
) -> Result<Vec<u8>, SeoStepsPureWireError> {
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    if ports.len() != 2 {
        return Err(SeoStepsPureWireError::InvalidInput);
    }
    let decode = |port: &str| {
        decode_monitoring_page(
            ports
                .get(&PortId::from(port))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
    };
    let input = MonitoringPageCompareInputV1 {
        baseline: decode("baseline")?,
        current: decode("current")?,
    };
    if input.baseline.request.scope.tenant_id != tenant
        || input.current.request.scope.tenant_id != tenant
    {
        return Err(monitoring_page_failure(
            MonitoringSeriesFailureV1::IncompatibleScope,
        ));
    }
    let output = CompareMonitoringPages::evaluate(&input).map_err(monitoring_page_failure)?;
    serialize_output(&output)
}

fn projection_schema<O: Operation, S: schemars::JsonSchema, I: schemars::JsonSchema>(
) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    let contract = O::contract();
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            (
                "selection".into(),
                descriptor::<S>(
                    &contract.inputs[&PortId::from("selection")],
                    WireRole::DeserializeInput,
                )?,
            ),
            (
                "observation".into(),
                descriptor::<I>(
                    &contract.inputs[&PortId::from("observation")],
                    WireRole::DeserializeInput,
                )?,
            ),
        ]),
        outputs: BTreeMap::from([(
            "output".into(),
            descriptor::<MonitoringPersistRequestV1>(
                &contract.outputs[&PortId::from("output")],
                WireRole::SerializeOutput,
            )?,
        )]),
        failure: descriptor::<MonitoringFailureV1>(
            &ArtifactSchema {
                id: "monitoring.failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    }
    .seal(&contract)
}

fn monitoring_page_schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    let contract = CompareMonitoringPages::contract();
    let input = |port: &str| {
        descriptor::<MonitoringObservationPageV1>(
            &contract.inputs[&PortId::from(port)],
            WireRole::DeserializeInput,
        )
    };
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            ("baseline".into(), input("baseline")?),
            ("current".into(), input("current")?),
        ]),
        outputs: BTreeMap::from([(
            "output".into(),
            descriptor::<MonitoringPageAssessmentV1>(
                &contract.outputs[&PortId::from("output")],
                WireRole::SerializeOutput,
            )?,
        )]),
        failure: descriptor::<MonitoringSeriesFailureV1>(
            &ArtifactSchema {
                id: "monitoring.series.compare_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    }
    .seal(&contract)
}

fn site_reconcile_schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    let contract = ReconcileSite::contract();
    let input = |port: &str| {
        contract
            .inputs
            .get(&PortId::from(port))
            .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)
    };
    let output = contract
        .outputs
        .get(&PortId::from("changes"))
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            (
                "tree".into(),
                descriptor::<IaBuildOutputV1>(input("tree")?, WireRole::DeserializeInput)?,
            ),
            (
                "links".into(),
                descriptor::<LinkPlanOutputV1>(input("links")?, WireRole::DeserializeInput)?,
            ),
            (
                "current".into(),
                descriptor::<SiteSnapshotV1>(input("current")?, WireRole::DeserializeInput)?,
            ),
        ]),
        outputs: BTreeMap::from([(
            "changes".into(),
            descriptor::<SiteChangesV1>(output, WireRole::SerializeOutput)?,
        )]),
        failure: descriptor::<SiteReconcileFailureV1>(
            &ArtifactSchema {
                id: "planning.site_reconcile_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    }
    .seal(&contract)
}

/// Effect descriptor belongs to the PostgreSQL writer, not the pure catalog.
pub fn site_plan_commit_owner_schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    owner_schema::<CommitSitePlan>(descriptor::<SitePlanCommitFailureV1>(
        &ArtifactSchema {
            id: "planning.site_plan_commit_failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)
}

pub use planning_contracts::operation_owner_schema_json::decode_site_plan_changes;

pub fn seo_steps_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    OPERATIONS
        .iter()
        .map(|entry| {
            let pinned = (entry.schema)()?;
            pinned.validate(&entry.contract)?;
            Ok((entry.contract.reference.clone(), pinned))
        })
        .collect()
}

pub use editorial_core::operation_owner_schema_json::{
    decode_editorial_draft_result, decode_editorial_generation_request,
    decode_manual_editorial_submission, editorial_allowed_support, editorial_effect_owner_schemas,
    encode_editorial_draft_result, encode_manual_completion_receipt,
    prepare_manual_editorial_completion, prompt_from_input,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_pure_operations::EditorialDraftInputV1;
    use schemars::Schema as JsonSchema;

    #[test]
    fn single_input_dispatch_rejects_named_ports_and_unknown_revisions() {
        for entry in OPERATIONS.iter() {
            if entry.has_named_ports() {
                assert_eq!(
                    execute_seo_steps_pure(&entry.contract.reference, b"{}"),
                    Err(SeoStepsPureWireError::InvalidInput)
                );
            }
            let mut unknown = entry.contract.reference.clone();
            unknown.revision = 0;
            assert_eq!(
                validate_seo_steps_pure_input(&unknown, b"{}"),
                Err(SeoStepsPureWireError::UnknownOperation)
            );
        }
    }

    #[test]
    fn editorial_effect_schemas_do_not_install_pure_routes() {
        let effects = editorial_effect_owner_schemas().unwrap();
        let pure = seo_steps_owner_schemas().unwrap();
        assert_eq!(effects.len(), 2);
        for contract in [
            GenerateEditorialDraft::contract(),
            SubmitManualEditorialDraft::contract(),
        ] {
            let entry = &effects[&contract.reference];
            entry.validate(&contract).unwrap();
            assert!(!pure.contains_key(&contract.reference));
            assert_eq!(
                execute_seo_steps_pure(&contract.reference, b"{}"),
                Err(SeoStepsPureWireError::UnknownOperation)
            );
        }
        let generation = &effects[&GenerateEditorialDraft::contract().reference];
        let manual = &effects[&SubmitManualEditorialDraft::contract().reference];
        assert_eq!(generation.schema.outputs, manual.schema.outputs);
    }

    #[test]
    fn manual_completion_preparation_binds_sealed_hashes_and_origin() {
        use crate::editorial_effect_contracts::{
            EditorialEffectScopeV1, ManualEditorialClaimV1, ManualEditorialResponseV1,
        };
        use contracts::generated::alegria::temporal::v1::{
            EditorialBrief, EditorialDraftGenerateInputPayload, LlmDraftRequest,
            SectionTemplateBinding, SeoVerifiedFactSupportState,
        };

        let mut task = EditorialDraftGenerateInputPayload {
            run_id: "origin-run".into(),
            provider_policy: "chat_manual".into(),
            request: Some(LlmDraftRequest {
                run_id: "origin-run".into(),
                request_key: "request-1".into(),
                provider_policy: "chat_manual".into(),
                output_contract: "llm_draft_candidate@2".into(),
                editorial_brief: Some(EditorialBrief {
                    locale_code: "ru".into(),
                    page_node_key: "test-page".into(),
                    truth_snapshot_ref: "snapshot-1".into(),
                    section_templates: vec![SectionTemplateBinding {
                        section_role: "timing".into(),
                        heading: "Сроки".into(),
                        required: true,
                        ..Default::default()
                    }],
                    verified_support: vec![SeoVerifiedFactSupportState {
                        support_ref: "rule1".into(),
                        role_type: "timeline_item".into(),
                        freshness_class: "fresh".into(),
                        fragment_text: "The decision normally takes 15 days.".into(),
                        source_url: "https://example.org/official".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let scope = operation_protocol::RunScope {
            tenant_id: "tenant-1".into(),
            run_id: "submission-run".into(),
        };
        let submission = SubmitManualEditorialDraftInputV1 {
            scope: EditorialEffectScopeV1 {
                tenant_id: scope.tenant_id.clone(),
                run_id: scope.run_id.clone(),
            },
            task_id: "a".repeat(64),
            input_sha256: "b".repeat(64),
            model: "test".into(),
            response: ManualEditorialResponseV1 {
                title: "Сроки рассмотрения заявления".into(),
                description: "Официальные сведения о порядке и сроках рассмотрения заявлений."
                    .into(),
                claims: BTreeMap::from([(
                    "timing".into(),
                    vec![ManualEditorialClaimV1 {
                        support_ref: "rule1".into(),
                        text: "Обычно решение принимается за 15 дней.".into(),
                        question: String::new(),
                        evidence_spans: Vec::new(),
                    }],
                )]),
            },
        };
        let submission_bytes = serde_json::to_vec(&submission).unwrap();
        let source_hash = operation_protocol::owner_content_hash(&submission_bytes);
        let command_hash = operation_protocol::owner_content_hash(b"{}");
        let prepare = |task_bytes: &[u8], sealed_source_hash: &str| {
            prepare_manual_editorial_completion(
                task_bytes,
                &submission_bytes,
                b"{}",
                sealed_source_hash,
                &command_hash,
                &scope,
            )
        };
        let task_bytes = serde_json::to_vec(&task).unwrap();
        let (bytes, hash) = prepare(&task_bytes, &source_hash).unwrap();
        let output = decode_editorial_draft_result(&bytes, &hash).unwrap();
        assert_eq!(output.page_node_key, "test-page");
        assert_eq!(output.draft.truth_snapshot_ref, "snapshot-1");
        assert_eq!(
            prepare(&task_bytes, &"0".repeat(64)),
            Err(EditorialEffectFailureV1::AdmissionRequired)
        );
        task.run_id = scope.run_id.clone();
        task.request.as_mut().unwrap().run_id = scope.run_id.clone();
        assert_eq!(
            prepare(&serde_json::to_vec(&task).unwrap(), &source_hash),
            Err(EditorialEffectFailureV1::TaskConflict)
        );
    }

    #[test]
    fn full_draft_result_hash_binds_metadata_and_exact_bytes() {
        let input = br###"{"page_node_key":"kitchen","draft_key":"draft-1","title":"Kitchen warranty","meta_description":"Coverage","draft":{"body_markdown":"# Kitchen warranty\n\n## Coverage\n\nFive years\n","locale":"en","truth_snapshot_ref":"","schema_markup_json":"","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Five years","support_refs":["source-1"],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"prose","heading":"Coverage","markdown":"Five years","support_refs":["source-1"],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###;
        let draft: EditorialDraftInputV1 = serde_json::from_slice(input).unwrap();
        let (bytes, hash) = encode_editorial_draft_result(&draft).unwrap();
        assert_eq!(decode_editorial_draft_result(&bytes, &hash).unwrap(), draft);
        let mut changed = draft.clone();
        changed.meta_description = "Other coverage".into();
        let (changed_bytes, changed_hash) = encode_editorial_draft_result(&changed).unwrap();
        assert_ne!(hash, changed_hash);
        assert!(decode_editorial_draft_result(&changed_bytes, &hash).is_err());
        changed = draft.clone();
        changed.draft.sections[0].support_refs.clear();
        let (_, changed_hash) = encode_editorial_draft_result(&changed).unwrap();
        assert_ne!(hash, changed_hash);
        let mut noncanonical = bytes;
        noncanonical.push(b' ');
        let noncanonical_hash = operation_protocol::owner_content_hash(&noncanonical);
        assert!(decode_editorial_draft_result(&noncanonical, &noncanonical_hash).is_err());
    }

    #[test]
    fn manual_wire_preflight_uses_execution_scope_not_task_origin() {
        let scope = operation_protocol::RunScope {
            tenant_id: "tenant-1".into(),
            run_id: "submission-run".into(),
        };
        let input = r#"{
            "scope":{"tenant_id":"tenant-1","run_id":"submission-run"},
            "task_id":"TASK_ID",
            "input_sha256":"INPUT_HASH",
            "model":"manual-model",
            "response":{"title":"Kitchen warranty","description":"Coverage",
                "claims":{"overview":[{"support_ref":"source-1","text":"Five years",
                    "question":"","evidence_spans":[]}]}}
        }"#
        .replace("TASK_ID", &"a".repeat(64))
        .replace("INPUT_HASH", &"b".repeat(64));
        assert!(decode_manual_editorial_submission(input.as_bytes(), &scope).is_ok());
        let mut foreign_scope = scope.clone();
        foreign_scope.run_id = "task-issuance-run".into();
        assert_eq!(
            decode_manual_editorial_submission(input.as_bytes(), &foreign_scope),
            Err(EditorialEffectFailureV1::InvalidScope)
        );
        let duplicate = input.replace("\"overview\":[", "\"overview\":[],\"overview\":[");
        assert_ne!(input, duplicate);
        assert!(decode_manual_editorial_submission(duplicate.as_bytes(), &scope).is_err());
        let forged = input.replacen('{', "{\"approved\":true,", 1);
        assert!(decode_manual_editorial_submission(forged.as_bytes(), &scope).is_err());
    }

    #[test]
    fn all_schemas_are_actual_owner_dto_structures_and_failure_is_precise() {
        let schemas = seo_steps_owner_schemas().unwrap();
        assert_eq!(schemas.len(), 27);
        for (operation, entry) in &schemas {
            let contract = [
                CompareMonitoringSeries::contract(),
                CompareMonitoringPages::contract(),
                ProjectHttpProbe::contract(),
                ProjectPageSpeed::contract(),
                ProjectCrux::contract(),
                ProjectSearchConsole::contract(),
                ProjectAnalytics::contract(),
                AuditTechnicalQuality::contract(),
                AuditBrowserQuality::contract(),
                ValidateDesignSiteSpec::contract(),
                ExtractProceduralRules::contract(),
                NormalizeSerpQueries::contract(),
                BuildSeoOpportunities::contract(),
                PrepareOpportunityInput::contract(),
                BuildInformationArchitecture::contract(),
                RecommendInternalLinks::contract(),
                ReconcileSite::contract(),
                AuthorSitePlan::contract(),
                CheckCmsReviewDecision::contract(),
                RedactEditorialPii::contract(),
                AssessEditorialContentContract::contract(),
                AssessEditorialDraftQuality::contract(),
                AssessEditorialPageAdmissibility::contract(),
                AssembleEditorialDraft::contract(),
                NormalizeEditorialDraft::contract(),
                ValidatePublishingPreview::contract(),
                DetectPublishingRebuildImpact::contract(),
            ]
            .into_iter()
            .find(|contract| &contract.reference == operation)
            .unwrap();
            entry.validate(&contract).unwrap();
            for dto in entry
                .schema
                .inputs
                .values()
                .chain(entry.schema.outputs.values())
            {
                let json: JsonSchema = serde_json::from_slice(&dto.descriptor_bytes).unwrap();
                assert_eq!(
                    json.get("$schema").unwrap(),
                    "https://json-schema.org/draft/2020-12/schema"
                );
                if dto.schema_id.as_str() == "design.site_spec.assessment" {
                    let variants = json.get("oneOf").unwrap().as_array().unwrap();
                    assert_eq!(variants.len(), 2);
                    for variant in variants {
                        assert_eq!(variant["type"], "object");
                        assert_eq!(variant["additionalProperties"], false);
                    }
                    assert!(variants.iter().any(|variant| {
                        variant["properties"]["status"]["const"] == "consistent"
                    }));
                    assert!(variants.iter().any(|variant| {
                        variant["properties"]["status"]["const"] == "needs_revision"
                            && variant["required"]
                                .as_array()
                                .is_some_and(|required| required.iter().any(|key| key == "issue"))
                    }));
                } else {
                    assert_eq!(json.get("type").unwrap(), "object");
                }
            }
        }
        assert_eq!(
            schemas[&ExtractProceduralRules::contract().reference]
                .schema
                .failure
                .descriptor_bytes,
            b"false"
        );
        assert_eq!(
            schemas[&ValidateDesignSiteSpec::contract().reference]
                .schema
                .failure
                .descriptor_bytes,
            b"false"
        );
        for operation in [
            NormalizeSerpQueries::contract().reference,
            BuildSeoOpportunities::contract().reference,
            PrepareOpportunityInput::contract().reference,
            BuildInformationArchitecture::contract().reference,
            RecommendInternalLinks::contract().reference,
            ReconcileSite::contract().reference,
            AuthorSitePlan::contract().reference,
            CheckCmsReviewDecision::contract().reference,
            RedactEditorialPii::contract().reference,
            AssessEditorialContentContract::contract().reference,
            AssessEditorialDraftQuality::contract().reference,
            AssessEditorialPageAdmissibility::contract().reference,
            AssembleEditorialDraft::contract().reference,
            NormalizeEditorialDraft::contract().reference,
            ValidatePublishingPreview::contract().reference,
            DetectPublishingRebuildImpact::contract().reference,
        ] {
            let schema: JsonSchema =
                serde_json::from_slice(&schemas[&operation].schema.failure.descriptor_bytes)
                    .unwrap();
            assert_eq!(
                schema.get("$schema").unwrap(),
                "https://json-schema.org/draft/2020-12/schema"
            );
            assert!(schema.as_object().is_some());
        }
    }

    #[test]
    fn draft_normalization_wire_rejects_inconsistent_content_and_authority() {
        let op = NormalizeEditorialDraft::contract().reference;
        let input = br###"{"page_node_key":"kitchen","draft_key":"draft-1","title":"Kitchen warranty","meta_description":"Warranty terms","draft":{"body_markdown":"# Kitchen warranty\r\n\r\n## Coverage\r\n\r\nFive years\r\n","locale":"en","truth_snapshot_ref":"snapshot-1","schema_markup_json":"","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Five years","support_refs":["source-1"],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"incorrect","heading":"Coverage","markdown":"Five years","support_refs":["source-1"],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###;
        assert!(execute_seo_steps_pure(&op, input).is_ok());
        let invalid = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("\"markdown\":\"Five years\"", "\"markdown\":\"Ten years\"");
        assert!(validate_seo_steps_pure_input(&op, invalid.as_bytes()).is_err());
        let forged = String::from_utf8(input.to_vec()).unwrap().replace(
            "\"draft_key\":\"draft-1\"",
            "\"draft_key\":\"draft-1\",\"approved\":true",
        );
        assert_eq!(
            validate_seo_steps_pure_input(&op, forged.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
    }

    #[test]
    fn draft_assembly_wire_rejects_missing_brief_and_extra_authority() {
        let op = AssembleEditorialDraft::contract().reference;
        let input = br#"{"policy":"existing_typed_editorial","brief":{"page_node_key":"kitchen","title":"Kitchen warranty","locale":"en","target_audience":"Homeowners","expertise_goal":"Explain warranty coverage","sections":[{"role":"overview","heading":"Coverage","required":true}],"required_link_targets":[]},"support":[]}"#;
        assert!(execute_seo_steps_pure(&op, input).is_ok());
        let invalid = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("\"required\":true", "\"required\":false");
        assert!(validate_seo_steps_pure_input(&op, invalid.as_bytes()).is_err());
        let forged = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("\"locale\":\"en\"", "\"locale\":\"en\",\"verified\":true");
        assert_eq!(
            validate_seo_steps_pure_input(&op, forged.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
    }

    #[test]
    fn page_admissibility_wire_rejects_forged_authority_and_unknown_lifecycle() {
        let op = AssessEditorialPageAdmissibility::contract().reference;
        let payload = br#"{"page_node_key":"kitchen","revision_id":"revision-1","lifecycle":"planned","canonical_slug":"kitchen","canonical_url_path":"/kitchen/","required_roles":["overview"],"support":[],"gaps":[],"contract_assessment":{"status":"structurally_consistent","evidence_basis":"caller_supplied","missing_required_roles":[],"violations":[]},"quality_assessment":{"policy":"existing_typed_editorial","status":"conditionally_consistent","evidence_basis":"caller_supplied","supported_claims":1,"unsupported_claims":0,"diagnostics":[]}}"#;
        assert!(execute_seo_steps_pure(&op, payload).is_ok());
        let invalid = String::from_utf8(payload.to_vec())
            .unwrap()
            .replace("\"planned\"", "\"ready_to_publish\"");
        assert_eq!(
            validate_seo_steps_pure_input(&op, invalid.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
        let forged = String::from_utf8(payload.to_vec())
            .unwrap()
            .replace("\"caller_supplied\"", "\"verified\"");
        assert_eq!(
            validate_seo_steps_pure_input(&op, forged.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
    }

    #[test]
    fn editorial_quality_wire_requires_known_policy_and_rejects_authority() {
        let op = AssessEditorialDraftQuality::contract().reference;
        let input = br#"{"policy":"existing_typed_editorial","draft":{"body_markdown":"","locale":"en","truth_snapshot_ref":"","schema_markup_json":"","sections":[],"expected_required_sections":["warranty"],"blocks":[],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"#;
        assert!(execute_seo_steps_pure(&op, input).is_ok());
        let invalid = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("existing_typed_editorial", "publish_ready");
        assert_eq!(
            validate_seo_steps_pure_input(&op, invalid.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
        let forged = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("\"locale\":\"en\"", "\"locale\":\"en\",\"verified\":true");
        assert_eq!(
            validate_seo_steps_pure_input(&op, forged.as_bytes()),
            Err(SeoStepsPureWireError::InvalidInput)
        );
    }

    #[test]
    fn editorial_contract_wire_rejects_authority_claim_and_implicit_brief() {
        let op = AssessEditorialContentContract::contract().reference;
        let empty = br#"{"required_roles":[],"content":{"blocks":[],"claims":[],"traceability":[],"links":[],"publish_links":null}}"#;
        assert!(matches!(
            validate_seo_steps_pure_input(&op, empty),
            Err(SeoStepsPureWireError::DomainFailure { .. })
        ));
        let forged = br#"{"required_roles":["warranty"],"content":{"blocks":[],"claims":[],"traceability":[],"links":[],"publish_links":null,"verified":true}}"#;
        assert_eq!(
            validate_seo_steps_pure_input(&op, forged),
            Err(SeoStepsPureWireError::InvalidInput)
        );
    }

    #[test]
    fn pii_wire_accepts_only_text_and_reports_bounded_coverage() {
        use crate::owner_pure_operations::{EditorialPiiCoverageV1, EditorialPiiOutputV1};

        let op = RedactEditorialPii::contract().reference;
        let output: EditorialPiiOutputV1 = serde_json::from_slice(
            &execute_seo_steps_pure(&op, br#"{"text":"Email test@example.test"}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(output.text, "Email [redacted:email]");
        assert_eq!(
            output.coverage,
            EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns
        );
        for malformed in [
            br#"{"text":"x","verified":true}"#.as_slice(),
            br#"{"text":"x","text":"y"}"#.as_slice(),
            br#"{"text":123}"#.as_slice(),
        ] {
            assert_eq!(
                validate_seo_steps_pure_input(&op, malformed),
                Err(SeoStepsPureWireError::InvalidInput)
            );
        }
    }

    #[test]
    fn exact_input_rejects_unknown_and_domain_failure_keeps_typed_payload() {
        let op = NormalizeSerpQueries::contract().reference;
        let good = br#"{"run_id":"run-a","queries":["travel visa"]}"#;
        validate_seo_steps_pure_input(&op, good).unwrap();
        assert!(execute_seo_steps_pure(&op, good).is_ok());
        assert_eq!(
            validate_seo_steps_pure_input(
                &op,
                br#"{"run_id":"run-a","queries":[],"unexpected":true}"#,
            ),
            Err(SeoStepsPureWireError::InvalidInput)
        );
        assert_eq!(
            validate_seo_steps_pure_input(&op, br#"{"run_id":"r","run_id":"s","queries":[]}"#),
            Err(SeoStepsPureWireError::InvalidInput)
        );
        let bad = br#"{"run_id":" ","queries":[]}"#;
        match execute_seo_steps_pure(&op, bad).unwrap_err() {
            SeoStepsPureWireError::DomainFailure {
                operation,
                failure_json,
            } => {
                assert_eq!(operation, op);
                let failure: crate::owner_pure_operations::SerpNormalizeFailureV1 =
                    serde_json::from_slice(&failure_json).unwrap();
                assert_eq!(
                    failure,
                    crate::owner_pure_operations::SerpNormalizeFailureV1::MissingRunId
                );
            }
            other => panic!("expected typed domain failure, got {other:?}"),
        }
    }
}
