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

/// Exact latest site reservation for journal reconciliation. This is
/// persisted evidence only: the caller still checks the local predecessor,
/// immutable bytes, current CMS state and independent public readback.
#[derive(Debug)]
pub struct AstroJournalEvidence {
    pub observations: Vec<editorial_core::publishing_contracts::PublicFileObservationV1>,
    pub finalized: bool,
    pub previous_delivery_key: Option<String>,
}

pub async fn read_astro_journal_evidence(
    conn: &mut sqlx::PgConnection,
    delivery_key: &str,
    origin: &str,
    context: &str,
    manifest_hash: &str,
    tenant: &str,
) -> Result<Option<AstroJournalEvidence>, sqlx::Error> {
    use editorial_core::publishing_contracts::PublicFileObservationV1;
    use sqlx::types::Json;

    let row: Option<(Json<Vec<PublicFileObservationV1>>, bool, Option<String>)> = sqlx::query_as(
        "SELECT a.expected_observations,f.delivery_key IS NOT NULL,d.previous_delivery_key
             FROM pipeline.publishing_delivery_attempts_v1 d
             JOIN pipeline.publishing_release_admissions_v1 a ON a.admission_key=d.admission_key
             LEFT JOIN pipeline.publishing_finalizations_v1 f ON f.delivery_key=d.delivery_key
             WHERE d.delivery_key=$1 AND d.origin=$2 AND a.origin=$2
               AND a.page_node_key IS NULL AND a.context_key=$3 AND a.candidate_hash=$4
               AND a.tenant_id=$5
               AND NOT EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 newer
                   WHERE newer.origin=d.origin AND (newer.reserved_at,newer.delivery_key)>(d.reserved_at,d.delivery_key))"
    )
    .bind(delivery_key)
    .bind(origin)
    .bind(context)
    .bind(manifest_hash)
    .bind(tenant)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(
        |(Json(observations), finalized, previous_delivery_key)| AstroJournalEvidence {
            observations,
            finalized,
            previous_delivery_key,
        },
    ))
}

/// Corroborate committed site release evidence before its journal may be
/// removed. Retired pages have a deprecated CMS identity and a verified
/// Gone route, not a document artifact in the new release.
pub async fn astro_finalization_matches_current_state(
    conn: &mut sqlx::PgConnection,
    delivery_key: &str,
    artifact_uri: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
            SELECT 1 FROM pipeline.publishing_finalizations_v1 f
            JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
            JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
            JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
            WHERE f.delivery_key=$1 AND a.page_node_key IS NULL
              AND f.published_links_v1 IS NOT NULL
              AND v.result_payload->'observations'=a.expected_observations
              AND v.result_payload->'route_effects'=a.approved_payload->'route_effects'
              AND jsonb_array_length(f.site_events_v1)=
                  jsonb_array_length(a.approved_payload#>'{selection,pages}')+
                  (SELECT count(*) FROM jsonb_array_elements(a.approved_payload->'route_plans') r
                      WHERE r#>>'{plan,action,kind}'='retire')
              AND NOT EXISTS(
                  SELECT 1 FROM jsonb_array_elements(f.site_events_v1) e
                  WHERE NOT EXISTS(
                      SELECT 1 FROM site.cms_pages p
                      JOIN site.cms_page_revisions r
                        ON r.page_node_key=p.page_node_key AND r.revision_id=p.current_revision_id
                      JOIN site.page_nodes n ON n.page_node_key=p.page_node_key
                      JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
                      JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
                      JOIN site.cms_publish_events ce ON ce.event_key=e->>'event_key'
                      WHERE p.page_node_key=e->>'page_key' AND r.revision_id=e->>'revision_id'
                        AND ce.page_node_key=p.page_node_key AND ce.revision_id=r.revision_id
                        AND ce.event_payload->>'delivery_key'=d.delivery_key
                        AND 'site|'||s.site_key=a.context_key AND o.tenant_id=a.tenant_id
                        AND (
                            (ce.event_type='seo_page_published'
                             AND p.current_status='published' AND r.revision_status='published'
                             AND n.lifecycle_state='published'
                             AND EXISTS(SELECT 1 FROM jsonb_array_elements(a.approved_payload#>'{selection,pages}') sel
                                 WHERE sel->>'page_key'=p.page_node_key AND sel->>'revision_id'=r.revision_id)
                             AND EXISTS(SELECT 1 FROM site.publish_artifacts pa
                                 WHERE pa.page_node_key=p.page_node_key AND pa.revision_id=r.revision_id
                                   AND pa.status='ready' AND pa.artifact_uri=$2
                                   AND pa.manifest_json->>'native_delivery_key'=d.delivery_key
                                   AND pa.manifest_json->>'native_manifest_hash'=a.candidate_hash))
                            OR
                            (ce.event_type='seo_page_deprecated'
                             AND p.current_status='deprecated' AND r.revision_status='deprecated'
                             AND n.lifecycle_state='deprecated' AND p.deprecated_at IS NOT NULL
                             AND EXISTS(
                                 SELECT 1 FROM jsonb_array_elements(a.approved_payload->'route_plans') plan
                                 JOIN LATERAL jsonb_array_elements(v.result_payload->'route_effects') effect
                                   ON effect->>'kind'='gone'
                                     AND rtrim(effect->>'path','/')=rtrim(plan#>>'{plan,public_path}','/')
                                 WHERE plan#>>'{plan,action,kind}'='retire'
                                   AND plan#>>'{page,page_key}'=p.page_node_key
                                   AND plan#>>'{plan,content_revision}'=r.revision_id))
                        )
                  )
              )
        )"#,
    )
    .bind(delivery_key)
    .bind(artifact_uri)
    .fetch_one(conn)
    .await
}

/// Recover only the original verification invocation's committed proof.
/// This is historical receipt recovery, NOT observation of the current
/// public site. Finalization and its complete Outbox were committed together.
pub async fn read_committed_astro_verification(
    conn: &mut sqlx::PgConnection,
    tenant: &str,
    context: &str,
    origin: &str,
    run: &str,
    receipt: &editorial_core::astro_snapshot::AstroDeliveryReceiptV1,
) -> Result<Option<editorial_core::astro_snapshot::AstroReleaseVerificationV1>, sqlx::Error> {
    use editorial_core::astro_snapshot::AstroReleaseVerificationV1;
    use sqlx::types::Json;

    let result: Option<Json<AstroReleaseVerificationV1>> = sqlx::query_scalar(
        "SELECT v.result_payload
         FROM pipeline.publishing_finalizations_v1 f
         JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
         JOIN pipeline.publishing_delivery_receipts_v1 r USING(delivery_key)
         JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
         JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
         WHERE f.delivery_key=$1 AND f.run_id=$2
           AND a.tenant_id=$3 AND a.context_key=$4 AND a.origin=$5
           AND d.origin=$5 AND a.page_node_key IS NULL
           AND r.result_payload=$6 AND a.result_payload=$7
           AND v.result_payload->>'delivery_key'=f.delivery_key
           AND v.result_payload#>>'{release,release_key}'=r.result_payload->>'release_key'
           AND v.result_payload#>>'{release,site_context}'=a.context_key
           AND v.result_payload#>>'{release,admission_key}'=a.admission_key
           AND v.result_payload#>>'{release,candidate_hash}'=a.candidate_hash
           AND v.result_payload#>>'{release,verification_key}'=v.verification_key
           AND v.result_payload->'observations'=a.expected_observations
           AND v.result_payload->'route_effects'=a.approved_payload->'route_effects'
           AND f.published_links_v1 IS NOT NULL AND f.site_events_v1 IS NOT NULL",
    )
    .bind(&receipt.delivery_key)
    .bind(run)
    .bind(tenant)
    .bind(context)
    .bind(origin)
    .bind(Json(receipt))
    .bind(Json(&receipt.admission))
    .fetch_optional(conn)
    .await?;
    Ok(result.map(|Json(proof)| proof))
}
