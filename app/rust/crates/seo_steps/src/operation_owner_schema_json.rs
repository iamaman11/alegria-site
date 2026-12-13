//! Strict owner-local DTO codec and structural attestations for pure SEO operations.
//!
//! The module does not authorize a provider effect, open a database, or install
//! a Temporal route. The separately deployed owner must validate scope and
//! provenance before it calls this deterministic dispatch.

use std::collections::BTreeMap;
use std::convert::Infallible;

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, Operation, OperationRef, OwnerDtoDescriptorFormatV3,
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
    EditorialAssemblyFailureV1, EditorialContractFailureV1, EditorialDraftInputV1,
    EditorialNormalizationFailureV1, EditorialPageAdmissibilityFailureV1, EditorialPiiFailureV1,
    EditorialQualityFailureV1, ExtractProceduralRules, NormalizeEditorialDraft,
    NormalizeSerpQueries, OpportunityBuildFailureV1, OwnerPureOperation, PlanningFailureV1,
    PrepareOpportunityInput, PrepareOpportunityInputFailureV1, RecommendInternalLinks,
    RedactEditorialPii, SerpNormalizeFailureV1,
};
use crate::quality_audit::{AuditBrowserQuality, AuditTechnicalQuality, QualityFailureV1};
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
    if operation == &CompareMonitoringSeries::contract().reference {
        return evaluate::<CompareMonitoringSeries>(payload);
    }
    if operation == &AuditTechnicalQuality::contract().reference {
        return evaluate::<AuditTechnicalQuality>(payload);
    }
    if operation == &AuditBrowserQuality::contract().reference {
        return evaluate::<AuditBrowserQuality>(payload);
    }
    if operation == &ValidateDesignSiteSpec::contract().reference {
        return evaluate_infallible::<ValidateDesignSiteSpec>(payload);
    }
    if operation == &ExtractProceduralRules::contract().reference {
        return evaluate_infallible::<ExtractProceduralRules>(payload);
    }
    if operation == &NormalizeSerpQueries::contract().reference {
        return evaluate::<NormalizeSerpQueries>(payload);
    }
    if operation == &BuildSeoOpportunities::contract().reference {
        return evaluate::<BuildSeoOpportunities>(payload);
    }
    if operation == &PrepareOpportunityInput::contract().reference {
        return evaluate::<PrepareOpportunityInput>(payload);
    }
    if operation == &BuildInformationArchitecture::contract().reference {
        return evaluate::<BuildInformationArchitecture>(payload);
    }
    if operation == &RecommendInternalLinks::contract().reference {
        return evaluate::<RecommendInternalLinks>(payload);
    }
    if operation == &RedactEditorialPii::contract().reference {
        return evaluate::<RedactEditorialPii>(payload);
    }
    if operation == &AssessEditorialContentContract::contract().reference {
        return evaluate::<AssessEditorialContentContract>(payload);
    }
    if operation == &AssessEditorialDraftQuality::contract().reference {
        return evaluate::<AssessEditorialDraftQuality>(payload);
    }
    if operation == &AssessEditorialPageAdmissibility::contract().reference {
        return evaluate::<AssessEditorialPageAdmissibility>(payload);
    }
    if operation == &AssembleEditorialDraft::contract().reference {
        return evaluate::<AssembleEditorialDraft>(payload);
    }
    if operation == &NormalizeEditorialDraft::contract().reference {
        return evaluate::<NormalizeEditorialDraft>(payload);
    }
    Err(SeoStepsPureWireError::UnknownOperation)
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
use crate::site_plan_author::{
    AuthorPlanFailureV1, AuthorSitePlan, AuthorSitePlanInputV1, SitePlanEditsV1,
};
use crate::site_reconcile_operation::{
    CommitSitePlan, ReconcileSite, SiteChangesV1, SitePlanCommitFailureV1, SiteReconcileFailureV1,
    SiteReconcileInputV1, SiteSnapshotV1,
};
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};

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
        let value = operation_protocol::decode_unique_schema_json(bytes)
            .map_err(|_| SeoStepsPureWireError::InvalidInput)?;
        serde_json::from_value(value).map_err(|_| SeoStepsPureWireError::InvalidInput)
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

/// Decode each available authoring port at ValidateOnly. A Produced current
/// snapshot is checked against server History and evaluated at execution.
pub fn validate_site_author_ports(
    ports: &BTreeMap<PortId, Vec<u8>>,
) -> Result<(), SeoStepsPureWireError> {
    let contract = AuthorSitePlan::contract();
    if ports.keys().any(|port| !contract.inputs.contains_key(port)) {
        return Err(SeoStepsPureWireError::InvalidInput);
    }
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(SeoStepsPureWireError::InputTooLarge);
    }
    if ports.len() == 2 {
        return execute_site_author_ports(ports).map(|_| ());
    }
    if let Some(bytes) = ports.get(&PortId::from("edits")) {
        let edits: SitePlanEditsV1 =
            decode_cms_port(bytes).map_err(|_| SeoStepsPureWireError::InvalidInput)?;
        edits.validate().map_err(author_failure)?;
    }
    if let Some(bytes) = ports.get(&PortId::from("current")) {
        let _: SiteSnapshotV1 =
            decode_cms_port(bytes).map_err(|_| SeoStepsPureWireError::InvalidInput)?;
    }
    Ok(())
}

fn author_failure(failure: AuthorPlanFailureV1) -> SeoStepsPureWireError {
    serde_json::to_vec(&failure).map_or(SeoStepsPureWireError::InvalidOutput, |failure_json| {
        SeoStepsPureWireError::DomainFailure {
            operation: AuthorSitePlan::contract().reference,
            failure_json,
        }
    })
}

pub fn execute_site_author_ports(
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
    let input = AuthorSitePlanInputV1 {
        current: decode_cms_port(
            ports
                .get(&PortId::from("current"))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
        .map_err(|_| SeoStepsPureWireError::InvalidInput)?,
        edits: decode_cms_port(
            ports
                .get(&PortId::from("edits"))
                .ok_or(SeoStepsPureWireError::InvalidInput)?,
        )
        .map_err(|_| SeoStepsPureWireError::InvalidInput)?,
    };
    let output = AuthorSitePlan::evaluate(&input).map_err(author_failure)?;
    serialize_output(&output)
}

fn site_author_schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    let contract = AuthorSitePlan::contract();
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            (
                "current".into(),
                descriptor::<SiteSnapshotV1>(
                    &contract.inputs[&PortId::from("current")],
                    WireRole::DeserializeInput,
                )?,
            ),
            (
                "edits".into(),
                descriptor::<SitePlanEditsV1>(
                    &contract.inputs[&PortId::from("edits")],
                    WireRole::DeserializeInput,
                )?,
            ),
        ]),
        outputs: BTreeMap::from([(
            "changes".into(),
            descriptor::<SiteChangesV1>(
                &contract.outputs[&PortId::from("changes")],
                WireRole::SerializeOutput,
            )?,
        )]),
        failure: descriptor::<AuthorPlanFailureV1>(
            &ArtifactSchema {
                id: "planning.site_plan.author_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    }
    .seal(&contract)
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
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| SeoStepsPureWireError::InvalidInput)?;
    serde_json::from_value(value).map_err(|_| SeoStepsPureWireError::InvalidInput)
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
    let entries = [
        monitoring_page_schema()?,
        projection_schema::<
            ProjectHttpProbe,
            HttpProbeProjectionSelectionV1,
            AvailabilityObservationV1,
        >()?,
        projection_schema::<
            ProjectPageSpeed,
            PageSpeedProjectionSelectionV1,
            PageSpeedObservationV1,
        >()?,
        projection_schema::<ProjectCrux, CruxProjectionSelectionV1, CruxObservationV1>()?,
        projection_schema::<
            ProjectSearchConsole,
            SearchConsoleProjectionSelectionV1,
            SearchPerformanceObservationV1,
        >()?,
        projection_schema::<
            ProjectAnalytics,
            AnalyticsProjectionSelectionV1,
            AnalyticsReportObservationV1,
        >()?,
        owner_schema::<CompareMonitoringSeries>(descriptor::<MonitoringSeriesFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("monitoring.series.compare_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AuditTechnicalQuality>(descriptor::<QualityFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("quality.audit.failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AuditBrowserQuality>(descriptor::<QualityFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("quality.audit.failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<ValidateDesignSiteSpec>(OwnerDtoDescriptorV3 {
            schema_id: ArtifactTypeId::from("design.site_spec.failure"),
            revision: 2,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: b"false".to_vec(),
        })?,
        owner_schema::<ExtractProceduralRules>(OwnerDtoDescriptorV3 {
            schema_id: ArtifactTypeId::from("seo_steps.infallible_failure"),
            revision: 1,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: b"false".to_vec(),
        })?,
        owner_schema::<NormalizeSerpQueries>(descriptor::<SerpNormalizeFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("seo_steps.serp_normalize_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<BuildSeoOpportunities>(descriptor::<OpportunityBuildFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("seo_steps.opportunity_build_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<PrepareOpportunityInput>(descriptor::<PrepareOpportunityInputFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("seo_steps.prepare_opportunity_input_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<BuildInformationArchitecture>(descriptor::<PlanningFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("planning.failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<RecommendInternalLinks>(descriptor::<PlanningFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("planning.failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<RedactEditorialPii>(descriptor::<EditorialPiiFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.pii_redaction_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AssessEditorialContentContract>(descriptor::<EditorialContractFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.contract_assessment_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AssessEditorialDraftQuality>(descriptor::<EditorialQualityFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.quality_assessment_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AssessEditorialPageAdmissibility>(descriptor::<
            EditorialPageAdmissibilityFailureV1,
        >(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.page_admissibility_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        owner_schema::<AssembleEditorialDraft>(descriptor::<EditorialAssemblyFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.draft_assembly_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
        site_reconcile_schema()?,
        site_author_schema()?,
        owner_schema::<ValidatePublishingPreview>(publishing_failure_schema()?)?,
        publishing_rebuild_schema()?,
        cms_review_owner_schemas()?
            .remove(&CheckCmsReviewDecision::contract().reference)
            .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?,
        owner_schema::<NormalizeEditorialDraft>(descriptor::<EditorialNormalizationFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.draft_normalization_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?)?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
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
    use serde_json::Value;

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
        let input = serde_json::json!({
            "scope":{"tenant_id":"tenant-1","run_id":"submission-run"},
            "task_id":"a".repeat(64),
            "input_sha256":"b".repeat(64),
            "model":"manual-model",
            "response":{"title":"Kitchen warranty","description":"Coverage",
                "claims":{"overview":[{"support_ref":"source-1","text":"Five years",
                    "question":"","evidence_spans":[]}]}}
        });
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(decode_manual_editorial_submission(&bytes, &scope).is_ok());
        let mut foreign_scope = scope.clone();
        foreign_scope.run_id = "task-issuance-run".into();
        assert_eq!(
            decode_manual_editorial_submission(&bytes, &foreign_scope),
            Err(EditorialEffectFailureV1::InvalidScope)
        );
        let duplicate = String::from_utf8(bytes)
            .unwrap()
            .replace("\"overview\":[", "\"overview\":[],\"overview\":[");
        assert!(decode_manual_editorial_submission(duplicate.as_bytes(), &scope).is_err());
        let mut forged = input;
        forged["approved"] = serde_json::json!(true);
        assert!(
            decode_manual_editorial_submission(&serde_json::to_vec(&forged).unwrap(), &scope)
                .is_err()
        );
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
                let json: Value = serde_json::from_slice(&dto.descriptor_bytes).unwrap();
                assert_eq!(
                    json["$schema"],
                    "https://json-schema.org/draft/2020-12/schema"
                );
                if dto.schema_id.as_str() == "design.site_spec.assessment" {
                    let variants = json["oneOf"].as_array().unwrap();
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
                    assert_eq!(json["type"], "object");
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
            let schema: Value =
                serde_json::from_slice(&schemas[&operation].schema.failure.descriptor_bytes)
                    .unwrap();
            assert_eq!(
                schema["$schema"],
                "https://json-schema.org/draft/2020-12/schema"
            );
            assert_ne!(schema, Value::Bool(false));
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
