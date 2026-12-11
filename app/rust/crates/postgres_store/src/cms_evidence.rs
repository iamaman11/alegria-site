//! Shared typed interpretation of the existing PostgreSQL CMS evidence.
//! Read-only validation; no provider, Temporal, or publication authority.
use editorial_core::cms_content::{
    CmsContentApprovedRequestV1, CmsContentApprovedV1, CmsContentCommitV1,
    CmsContentFailureV1 as Failure, CmsContentReceiptV1, CmsContentReviewReceiptV1,
    CmsEvidenceFindingV1, CmsEvidenceStateV1, ContentBlockBodyV1, ContentEvidenceV1,
};
use operation_protocol::owner_content_hash;
use serde::Deserialize;
use truth_domain::{
    knowledge_model::KnowledgeScopeV1,
    knowledge_schema_store::KnowledgeSchemaFailureV1 as StorageFailure,
    operations::FactSourceV1,
    verified_knowledge_read::{
        VerifiedKnowledgeReadV1, VerifiedKnowledgeSelectionV1, VerifiedKnowledgeUseV1,
    },
};

use crate::knowledge_schema_store::{verified_record, FragmentMaterial, VerifiedReadState};

fn storage_failure(error: StorageFailure) -> Failure {
    match error {
        StorageFailure::AdmissionDenied => Failure::AdmissionDenied,
        StorageFailure::InvalidInput => Failure::InvalidInput,
        StorageFailure::GovernancePending => Failure::GovernancePending,
        StorageFailure::RevisionConflict => Failure::RevisionConflict,
        StorageFailure::PersistenceUnavailable => Failure::PersistenceUnavailable,
        StorageFailure::ReceiptInvalid => Failure::ReceiptInvalid,
        StorageFailure::OutcomeUnknown => Failure::OutcomeUnknown,
        StorageFailure::WireInvalid => Failure::WireInvalid,
        StorageFailure::ResultTooLarge => Failure::ResultTooLarge,
        StorageFailure::OwnerNotInstalled => Failure::OwnerNotInstalled,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceMaterial {
    Knowledge(Box<VerifiedReadState>),
    Source(Box<FragmentMaterial>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedEvidence {
    reference: ContentEvidenceV1,
    scope: KnowledgeScopeV1,
    material: EvidenceMaterial,
}

pub fn verify_evidence(
    request: &CmsContentCommitV1,
    resolved: Vec<ResolvedEvidence>,
    tenant: &str,
    current: bool,
) -> Result<Vec<CmsEvidenceFindingV1>, Failure> {
    let mut expected = request.content.evidence_references();
    let mut findings = Vec::with_capacity(resolved.len());
    if expected.len() != resolved.len() {
        return Err(Failure::ReceiptInvalid);
    }
    for item in resolved {
        if !expected.remove(&item.reference)
            || !item.scope.valid_for(tenant)
            || item.scope.site_key != request.page.site_key
        {
            return Err(Failure::ReceiptInvalid);
        }
        let context = format!("topic|{}|{}", item.scope.site_key, item.scope.topic_key);
        let finding = match (&item.reference, item.material) {
            (
                ContentEvidenceV1::Knowledge {
                    context_key,
                    claim_key,
                    revision,
                    receipt_hash,
                },
                EvidenceMaterial::Knowledge(state),
            ) if *context_key == context => {
                let read = VerifiedKnowledgeReadV1 {
                    scope: item.scope,
                    claim_key: claim_key.clone(),
                    selection: if current {
                        VerifiedKnowledgeSelectionV1::Current
                    } else {
                        VerifiedKnowledgeSelectionV1::Exact {
                            revision: *revision,
                        }
                    },
                };
                read.validate(tenant).map_err(storage_failure)?;
                let record = verified_record(&read, *state, tenant).map_err(storage_failure)?;
                let bytes =
                    serde_json::to_vec(&record.receipt).map_err(|_| Failure::WireInvalid)?;
                if current && record.use_state == VerifiedKnowledgeUseV1::Revoked {
                    CmsEvidenceStateV1::KnowledgeRevoked
                } else if current && record.receipt.commit.revision != *revision {
                    CmsEvidenceStateV1::KnowledgeSuperseded
                } else {
                    if record.evidence.is_none() || owner_content_hash(&bytes) != *receipt_hash {
                        return Err(Failure::ReceiptInvalid);
                    }
                    match (current, record.use_state) {
                        (false, VerifiedKnowledgeUseV1::Historical) => {
                            CmsEvidenceStateV1::KnowledgeHistorical
                        }
                        (true, VerifiedKnowledgeUseV1::CurrentEligible) => {
                            CmsEvidenceStateV1::KnowledgeCurrent
                        }
                        (true, VerifiedKnowledgeUseV1::CurrentHeld) => {
                            CmsEvidenceStateV1::KnowledgeHeld
                        }
                        _ => return Err(Failure::ReceiptInvalid),
                    }
                }
            }
            (
                ContentEvidenceV1::Source {
                    context_key,
                    source_key,
                    snapshot_ref,
                    section_id,
                    section_content_hash,
                },
                EvidenceMaterial::Source(material),
            ) if *context_key == context => {
                let identity = FactSourceV1 {
                    source_key: source_key.clone(),
                    snapshot_ref: snapshot_ref.clone(),
                    section_id: section_id.clone(),
                };
                if !identity.reference_valid() {
                    return Err(Failure::InvalidInput);
                }
                let section = material
                    .resolve(&item.scope, &identity, tenant)
                    .map_err(storage_failure)?
                    .ok_or(Failure::ReceiptInvalid)?;
                if owner_content_hash(section.text.as_bytes()) != *section_content_hash {
                    return Err(Failure::ReceiptInvalid);
                }
                for block in &request.content.blocks {
                    if let ContentBlockBodyV1::Quote { text, source } = &block.body {
                        if source == &item.reference && !section.text.contains(text.as_str()) {
                            return Err(Failure::ReceiptInvalid);
                        }
                    }
                }
                CmsEvidenceStateV1::SourceExact
            }
            _ => return Err(Failure::ReceiptInvalid),
        };
        findings.push(CmsEvidenceFindingV1 {
            reference: item.reference,
            state: finding,
        });
    }
    findings.sort_by(|left, right| left.reference.cmp(&right.reference));
    Ok(findings)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedState {
    revision: CmsContentReceiptV1,
    decision: CmsContentReviewReceiptV1,
    evidence: Vec<ResolvedEvidence>,
}

/// The CMS selector and release preflight must interpret identical evidence.
pub fn verify_approved_state(
    state: ApprovedState,
    request: &CmsContentApprovedRequestV1,
    tenant: &str,
) -> Result<CmsContentApprovedV1, Failure> {
    request.validate(tenant)?;
    let restored = CmsContentCommitV1 {
        page: state.revision.page.clone(),
        expected_revision_id: state.revision.base_revision_id.clone(),
        reason: state.revision.reason.clone(),
        content: state.revision.content.clone(),
    };
    let evidence = verify_evidence(&restored, state.evidence, tenant, true)?;
    let knowledge_current = evidence.iter().all(|finding| {
        matches!(
            finding.state,
            CmsEvidenceStateV1::KnowledgeCurrent | CmsEvidenceStateV1::SourceExact
        )
    });
    let result = CmsContentApprovedV1 {
        revision: state.revision,
        decision: state.decision,
        evidence,
        knowledge_current,
    };
    result.validate_for(request)?;
    Ok(result)
}

/// Reuse the same verified approval for every exact page in a release
/// snapshot. No caller assertion or saved readiness flag can substitute
/// for the owner's typed current evidence.
pub fn verify_release_approvals(
    snapshot: &editorial_core::astro_snapshot::AstroSiteSnapshotV1,
    approvals: Vec<ApprovedState>,
    tenant: &str,
) -> Result<(), editorial_core::publishing_contracts::PublishingFailureV1> {
    release_approval_hash(snapshot, approvals, tenant).map(|_| ())
}

/// Bind the exact current decisions, not merely a boolean approval flag.
pub fn release_approval_hash(
    snapshot: &editorial_core::astro_snapshot::AstroSiteSnapshotV1,
    approvals: Vec<ApprovedState>,
    tenant: &str,
) -> Result<String, editorial_core::publishing_contracts::PublishingFailureV1> {
    use editorial_core::publishing_contracts::PublishingFailureV1 as F;
    if snapshot.validate(tenant).is_err() || approvals.len() != snapshot.pages.len() {
        return Err(F::ContentMismatch);
    }
    let mut decisions = Vec::with_capacity(approvals.len());
    for (page, state) in snapshot.pages.iter().zip(approvals) {
        let request = CmsContentApprovedRequestV1 {
            page: page.revision.page.clone(),
            revision_id: page.revision.revision_id.clone(),
        };
        let approved =
            verify_approved_state(state, &request, tenant).map_err(|_| F::ContentMismatch)?;
        if approved.revision != page.revision || !approved.knowledge_current {
            return Err(F::StaleRelease);
        }
        decisions.push(approved.decision);
    }
    let bytes = serde_json::to_vec(&decisions).map_err(|_| F::ContentMismatch)?;
    Ok(owner_content_hash(&bytes))
}
