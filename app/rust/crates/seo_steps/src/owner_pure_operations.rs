//! Independent, versioned source-owner contracts for pure SEO decisions.
//!
//! These owner DTOs intentionally do not replace permissive historical
//! Temporal V1 protobuf payloads. They are strict, directly schema-generatable
//! boundaries for a separately deployed owner Child/ValidateOnly adapter.
//! Registration here never creates a route, grants source authority, or starts
//! a provider effect. A new owner release does not require editing the DAG.

use operation_protocol::{ContractCatalog, PlanError};

mod editorial;
mod planning;
mod procedural;
mod search_demand;

pub use editorial_core::cms_review_contracts::{
    CheckCmsReviewDecision, CmsCheckedDecisionV1, CmsDecisionCheckInputV1,
};
pub use editorial_core::owner_pure_operations::{
    AssembleEditorialDraft, EditorialAssemblyBlockV1, EditorialAssemblyBriefV1,
    EditorialAssemblyFailureV1, EditorialAssemblyInputV1, EditorialAssemblyOutputV1,
    EditorialAssemblySectionV1, EditorialAssemblyStatusV1, EditorialContractEvidenceV1,
    EditorialDraftInputV1, EditorialNormalizationFailureV1, EditorialNormalizedRevisionV1,
    EditorialPageAdmissibilityIssueV1, EditorialPageAdmissibilityOutputV1,
    EditorialPageAdmissibilityStatusV1, EditorialQualityPolicyV1, NormalizeEditorialDraft,
};
pub use operation_protocol::OwnerPureOperation;

pub use editorial::*;
pub use planning::*;
pub use procedural::*;
pub use search_demand::*;

/// The source owner's explicit, versioned contract list; it is not a
/// separately installed trusted route catalog or worker readiness proof.
pub fn owner_pure_contracts() -> Result<ContractCatalog, PlanError> {
    let mut catalog = ContractCatalog::default();
    catalog.register::<crate::design_spec::ValidateDesignSiteSpec>()?;
    catalog.register::<crate::quality_audit::AuditTechnicalQuality>()?;
    catalog.register::<crate::quality_audit::AuditBrowserQuality>()?;
    catalog.register::<crate::monitoring_series::CompareMonitoringSeries>()?;
    catalog.register::<crate::monitoring_series::CompareMonitoringPages>()?;
    catalog.register::<crate::monitoring_projection::ProjectHttpProbe>()?;
    catalog.register::<crate::monitoring_projection::ProjectPageSpeed>()?;
    catalog.register::<crate::monitoring_projection::ProjectCrux>()?;
    catalog.register::<crate::monitoring_projection::ProjectSearchConsole>()?;
    catalog.register::<crate::monitoring_projection::ProjectAnalytics>()?;
    catalog.register::<ExtractProceduralRules>()?;
    catalog.register::<NormalizeSerpQueries>()?;
    catalog.register::<BuildSeoOpportunities>()?;
    catalog.register::<PrepareOpportunityInput>()?;
    catalog.register::<BuildInformationArchitecture>()?;
    catalog.register::<crate::site_plan_author::AuthorSitePlan>()?;
    catalog.register::<RecommendInternalLinks>()?;
    catalog.register::<crate::site_reconcile_operation::ReconcileSite>()?;
    catalog.register::<RedactEditorialPii>()?;
    catalog.register::<AssessEditorialContentContract>()?;
    catalog.register::<AssessEditorialDraftQuality>()?;
    catalog.register::<AssessEditorialPageAdmissibility>()?;
    catalog.register::<AssembleEditorialDraft>()?;
    catalog.register::<NormalizeEditorialDraft>()?;
    catalog.register::<CheckCmsReviewDecision>()?;
    catalog.register::<crate::publishing_operations::ValidatePublishingPreview>()?;
    catalog.register::<crate::publishing_operations::DetectPublishingRebuildImpact>()?;
    Ok(catalog)
}

#[cfg(test)]
mod tests;
