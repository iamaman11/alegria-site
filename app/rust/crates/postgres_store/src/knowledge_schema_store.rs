//! Existing PostgreSQL owner adapter. The native Temporal admission must
//! install the private SQL functions before any product action can use them.

use editorial_core::media_library::MaterializedMediaV1;
use serde::Deserialize;
use sqlx::{types::Json, PgPool, Postgres, Transaction};
use truth_domain::authored_source::{
    AuthoredSourceImportV1, AuthoredSourceReceiptV1, AuthoredSourceSummaryV1,
    SuppliedOfficeImportV1, SuppliedPdfImportV1,
};
use truth_domain::knowledge_candidate_store::{
    assess_admissibility, assess_verified_competitors, AdmissibilityBasisV1,
    CandidateExpertDecisionV1, ExpertDecisionPageV1, ExpertDecisionQueryV1,
    KnowledgeAdmissibilityReportV1, KnowledgeAdmissibilityRequestV1,
    KnowledgeCandidateCommitResultV1, KnowledgeCandidateCommitV1, KnowledgeCandidateReadResultV1,
    KnowledgeCandidateReadV1, KnowledgeCandidateReceiptV1, RecordedCandidateExpertDecisionV1,
    RecordedKnowledgeCandidateV1, VerifiedCompetitor, VerifiedKnowledgeBasisRefV1,
    VerifiedKnowledgeChangeV1, VerifiedKnowledgeCommitResultV1, VerifiedKnowledgeCommitV1,
    VerifiedKnowledgeFindingV1, VerifiedKnowledgeReceiptV1,
};
use truth_domain::knowledge_entities::{
    assess_dictionary, assess_dictionary_commit, lookup_entities, EntityDictionaryCommitReceiptV1,
    EntityDictionaryCommitRequestV1, EntityDictionaryCommitResultV1, EntityDictionaryReadRequestV1,
    EntityDictionaryReadResultV1, EntityDictionaryV1,
};
use truth_domain::knowledge_model::{
    CalendarDateV1, ClaimAssessmentStatusV1, EvidenceSectionV1, KnowledgeSchemaV1,
};
use truth_domain::knowledge_schema_store::{
    KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaCommitRequestV1,
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaReadRequestV1, KnowledgeSchemaReadResultV1,
};
use truth_domain::research_questions::{
    RecordedResearchQuestionV1, ResearchQuestionCommitResultV1, ResearchQuestionCommitV1,
    ResearchQuestionPageV1, ResearchQuestionQueryV1,
};
use truth_domain::source_catalog::{
    ExpectedSourceSectionV1, SourceCatalogReadResultV1, SourceCatalogReadV1,
    SourceCatalogSelectionV1, SourceCorpusCursorV1, SourcePolicyAssessmentV1, SourceProvenanceV1,
    SourceSnapshotRefV1, SourceSnapshotSummaryV1,
};
use truth_domain::source_fragment_decisions::{
    RecordedSourceFragmentDecisionV1, SourceFragmentDecisionReadResultV1,
    SourceFragmentDecisionReadV1, SourceFragmentDecisionResultV1, SourceFragmentDecisionV1,
};
use truth_domain::source_search_review::{ReviewSourceSearchV2, ReviewedSourceSearchV2};
use truth_domain::source_policy::{
    RecordedSourcePolicyV1, SourcePolicyCommitV1, SourcePolicyReadResultV1, SourcePolicyReadV1,
    SourcePolicyReceiptV1,
};
use truth_domain::vector_embedding_contract::EmbeddingRequestV1;
use truth_domain::vector_rerank::{PrepareSourceRerankV1, RerankRequestV1};
use truth_domain::vector_similarity::{
    compare_matrix_revisions, SourceMatrixReadResultV1, SourceMatrixReadV1, SourceMatrixSelectionV1,
};
use truth_domain::vector_sources::{
    PrepareSourceEmbeddingsV1, ReviewedSourceSearchV1, SourceSearchCandidatesV1,
};
use truth_domain::verified_knowledge_read::{
    validity_contains, CurrentKnowledgeAssessmentV1, VerifiedKnowledgeEvidenceV1,
    VerifiedKnowledgeReadResultV1, VerifiedKnowledgeReadV1, VerifiedKnowledgeRecordV1,
    VerifiedKnowledgeSearchHitV1, VerifiedKnowledgeSearchPageV1, VerifiedKnowledgeSearchV1,
    VerifiedKnowledgeSelectionV1, VerifiedKnowledgeUseV1,
};
use uuid::Uuid;

pub struct KnowledgeSchemaRun<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub parent_run: &'a str,
    pub parent_start: &'a [u8],
    pub input_bytes: &'a [u8],
    pub tenant_id: &'a str,
}

pub async fn commit(
    pool: &PgPool,
    request: &KnowledgeSchemaCommitRequestV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<KnowledgeSchemaCommitReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let stored: Json<KnowledgeSchemaCommitReceiptV1> =
        sqlx::query_scalar("SELECT pipeline.commit_knowledge_schema_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    stored.0.validate_for(request, dispatch_key)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(stored.0)
}

pub async fn read(
    pool: &PgPool,
    request: &KnowledgeSchemaReadRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<KnowledgeSchemaReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let stored: Json<KnowledgeSchemaReadResultV1> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_schema_v2($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    stored.0.validate_for(request)?;
    Ok(stored.0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DictionaryWriteState {
    schema: KnowledgeSchemaV1,
    previous: Option<EntityDictionaryV1>,
    receipt: Option<EntityDictionaryCommitReceiptV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDictionary {
    schema: KnowledgeSchemaV1,
    dictionary: EntityDictionaryV1,
}

/// Read the authoritative schema and previous revision under transaction
/// locks, validate the proposed dictionary in the domain, then write the
/// exact admitted bytes in the same transaction. A rejected proposal is
/// a typed diagnostic result, not a persisted dictionary revision.
pub async fn commit_dictionary(
    pool: &PgPool,
    request: &EntityDictionaryCommitRequestV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<EntityDictionaryCommitResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let query = |write: bool| {
        sqlx::query_scalar::<_, Json<DictionaryWriteState>>(
            "SELECT pipeline.write_knowledge_entity_dictionary_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch_key)
        .bind(run.instance)
        .bind(write)
    };
    let state = query(false).fetch_one(&mut *tx).await.map_err(db_error)?.0;
    let findings = assess_dictionary_commit(
        request,
        &state.schema,
        state.previous.as_ref(),
        run.tenant_id,
    );
    if !findings.is_empty() {
        if state.receipt.is_some() {
            return Err(Failure::ReceiptInvalid);
        }
        tx.rollback().await.map_err(db_error)?;
        return Ok(EntityDictionaryCommitResultV1::Rejected { findings });
    }
    let expected = EntityDictionaryCommitReceiptV1::for_request(request, dispatch_key);
    let receipt = match state.receipt {
        Some(receipt) => receipt,
        None => {
            let committed = query(true).fetch_one(&mut *tx).await.map_err(db_error)?.0;
            if committed.schema != state.schema || committed.previous != state.previous {
                return Err(Failure::ReceiptInvalid);
            }
            committed.receipt.ok_or(Failure::ReceiptInvalid)?
        }
    };
    if receipt != expected {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(EntityDictionaryCommitResultV1::Committed { receipt })
}

pub async fn read_dictionary(
    pool: &PgPool,
    request: &EntityDictionaryReadRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<EntityDictionaryReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let stored: Option<Json<StoredDictionary>> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_entity_dictionary_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let Some(Json(stored)) = stored else {
        return Ok(EntityDictionaryReadResultV1::NotFound);
    };
    let dictionary = stored.dictionary;
    if dictionary.scope != request.scope
        || dictionary.schema_key != request.schema_key
        || matches!(request.version,
            truth_domain::knowledge_schema_store::KnowledgeSchemaVersionV1::Exact { revision }
                if revision != dictionary.revision)
        || !assess_dictionary(&dictionary, &stored.schema, run.tenant_id).is_empty()
    {
        return Err(Failure::ReceiptInvalid);
    }
    let lookup = request
        .lookup
        .as_ref()
        .map(|query| lookup_entities(&dictionary, query));
    Ok(EntityDictionaryReadResultV1::Found { dictionary, lookup })
}

/// Resolve only the prior independently confirmed media receipt for this
/// exact import invocation. The transaction stays with the native owner.
async fn resolve_supplied_material_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    original: &editorial_core::media_library::MaterializedMediaRefV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
    statement: &'static str,
) -> Result<MaterializedMediaV1, Failure> {
    let stored: Json<MaterializedMediaV1> = sqlx::query_scalar(statement)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch_key)
        .bind(run.instance)
        .bind(Option::<Json<AuthoredSourceImportV1>>::None)
        .bind(Option::<String>::None)
        .bind(Option::<i32>::None)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    if &stored.0.reference != original {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(stored.0)
}

async fn persist_supplied_material_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    material: &AuthoredSourceImportV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
    statement: &'static str,
) -> Result<AuthoredSourceReceiptV1, Failure> {
    material.validate(run.tenant_id)?;
    let summary = material.summary();
    summary.validate(run.tenant_id)?;
    let stored: Json<AuthoredSourceSummaryV1> = sqlx::query_scalar(statement)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch_key)
        .bind(run.instance)
        .bind(Json(material))
        .bind(&summary.content_hash)
        .bind(i32::try_from(summary.section_count).map_err(|_| Failure::InvalidInput)?)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    if stored.0 != summary {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(AuthoredSourceReceiptV1 {
        source: stored.0,
        dispatch_key: dispatch_key.into(),
    })
}

pub async fn resolve_supplied_pdf_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    request: &SuppliedPdfImportV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<MaterializedMediaV1, Failure> {
    request.validate(run.tenant_id)?;
    resolve_supplied_material_in_tx(
        tx,
        &request.original,
        run,
        dispatch_key,
        "SELECT pipeline.import_supplied_pdf_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .await
}

pub async fn persist_supplied_pdf_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    material: &AuthoredSourceImportV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<AuthoredSourceReceiptV1, Failure> {
    persist_supplied_material_in_tx(
        tx,
        material,
        run,
        dispatch_key,
        "SELECT pipeline.import_supplied_pdf_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .await
}

pub async fn resolve_supplied_office_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    request: &SuppliedOfficeImportV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<MaterializedMediaV1, Failure> {
    request.validate(run.tenant_id)?;
    resolve_supplied_material_in_tx(
        tx,
        &request.original,
        run,
        dispatch_key,
        "SELECT pipeline.import_supplied_office_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .await
}

pub async fn persist_supplied_office_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    material: &AuthoredSourceImportV1,
    run: &KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<AuthoredSourceReceiptV1, Failure> {
    persist_supplied_material_in_tx(
        tx,
        material,
        run,
        dispatch_key,
        "SELECT pipeline.import_supplied_office_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .await
}

pub async fn import_authored_source(
    pool: &PgPool,
    request: &AuthoredSourceImportV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<AuthoredSourceReceiptV1, Failure> {
    request.validate_authored_input(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let summary = request.summary();
    let stored: Json<AuthoredSourceSummaryV1> =
        sqlx::query_scalar("SELECT pipeline.import_authored_source_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .bind(&summary.content_hash)
            .bind(i32::try_from(summary.section_count).map_err(|_| Failure::InvalidInput)?)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if stored.0 != summary {
        return Err(Failure::ReceiptInvalid);
    }
    let receipt = AuthoredSourceReceiptV1 {
        source: stored.0,
        dispatch_key: dispatch_key.into(),
    };
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CatalogRow {
    Authored {
        summary: AuthoredSourceSummaryV1,
        policy: Option<RecordedSourcePolicyV1>,
        latest_observed_at_utc_seconds: u64,
        observation_count: u64,
        recorded_at_utc_seconds: u64,
    },
    Captured {
        source_key: String,
        snapshot_ref: String,
        requested_url: String,
        redirect_chain: Vec<String>,
        content_type: String,
        content_hash: String,
        policy: Option<RecordedSourcePolicyV1>,
        observed_at_utc_seconds: u64,
        recorded_at_utc_seconds: u64,
        section_ids: Vec<i64>,
    },
}

impl CatalogRow {
    pub(super) fn summary(
        &self,
        scope: &truth_domain::knowledge_model::KnowledgeScopeV1,
        tenant: &str,
        assessed_at: u64,
    ) -> Result<SourceSnapshotSummaryV1, Failure> {
        let summary = match self {
            Self::Authored {
                summary,
                policy,
                latest_observed_at_utc_seconds,
                observation_count,
                recorded_at_utc_seconds,
            } => {
                summary.validate(tenant)?;
                if &summary.scope != scope {
                    return Err(Failure::ReceiptInvalid);
                }
                let reference = SourceSnapshotRefV1 {
                    source_key: format!("authored:{}", summary.source_key),
                    snapshot_ref: summary.snapshot_key.clone(),
                };
                SourceSnapshotSummaryV1 {
                    assessment: SourcePolicyAssessmentV1::assess(
                        scope,
                        &reference,
                        *latest_observed_at_utc_seconds,
                        assessed_at,
                        policy.clone(),
                    )?,
                    first_section: Some(reference.fragment("0".into())),
                    reference,
                    provenance: SourceProvenanceV1::Authored {
                        origin: summary.origin,
                        origin_reference: summary.origin_reference.clone(),
                        permission: summary.permission,
                    },
                    observed_at_utc_seconds: summary.observed_at_utc_seconds,
                    latest_observed_at_utc_seconds: *latest_observed_at_utc_seconds,
                    observation_count: *observation_count,
                    recorded_at_utc_seconds: *recorded_at_utc_seconds,
                    published_at_utc_seconds: None,
                    content_hash: summary.content_hash.clone(),
                    section_count: summary.section_count,
                }
            }
            Self::Captured {
                source_key,
                snapshot_ref,
                requested_url,
                redirect_chain,
                content_type,
                content_hash,
                policy,
                observed_at_utc_seconds,
                recorded_at_utc_seconds,
                section_ids,
            } => {
                let reference = SourceSnapshotRefV1 {
                    source_key: source_key.clone(),
                    snapshot_ref: snapshot_ref.clone(),
                };
                if !source_key.starts_with("https://")
                    || redirect_chain.first() != Some(requested_url)
                    || redirect_chain.last() != Some(source_key)
                    || section_ids.iter().any(|id| *id <= 0)
                    || section_ids
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        != section_ids.len()
                {
                    return Err(Failure::ReceiptInvalid);
                }
                SourceSnapshotSummaryV1 {
                    assessment: SourcePolicyAssessmentV1::assess(
                        scope,
                        &reference,
                        *observed_at_utc_seconds,
                        assessed_at,
                        policy.clone(),
                    )?,
                    first_section: section_ids
                        .first()
                        .map(|id| reference.fragment(id.to_string())),
                    reference,
                    provenance: SourceProvenanceV1::Captured {
                        requested_url: requested_url.clone(),
                        final_url: source_key.clone(),
                        redirect_chain: redirect_chain.clone(),
                        content_type: content_type.clone(),
                    },
                    observed_at_utc_seconds: *observed_at_utc_seconds,
                    latest_observed_at_utc_seconds: *observed_at_utc_seconds,
                    observation_count: 1,
                    recorded_at_utc_seconds: *recorded_at_utc_seconds,
                    published_at_utc_seconds: None,
                    content_hash: content_hash.clone(),
                    section_count: section_ids.len(),
                }
            }
        };
        if !summary.reference.valid()
            || summary.observed_at_utc_seconds == 0
            || summary.latest_observed_at_utc_seconds < summary.observed_at_utc_seconds
            || summary.observation_count == 0
            || summary.recorded_at_utc_seconds == 0
            || summary.content_hash.len() != 64
            || !summary
                .content_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(summary)
    }

    fn next_section(
        &self,
        identity: &truth_domain::operations::FactSourceV1,
    ) -> Option<truth_domain::operations::FactSourceV1> {
        match self {
            Self::Authored { summary, .. } => identity
                .section_id
                .parse::<usize>()
                .ok()
                .and_then(|order| order.checked_add(1))
                .filter(|next| *next < summary.section_count)
                .map(|next| truth_domain::operations::FactSourceV1 {
                    section_id: next.to_string(),
                    ..identity.clone()
                }),
            Self::Captured { section_ids, .. } => section_ids
                .iter()
                .position(|id| id.to_string() == identity.section_id)
                .and_then(|position| section_ids.get(position + 1))
                .map(|id| truth_domain::operations::FactSourceV1 {
                    section_id: id.to_string(),
                    ..identity.clone()
                }),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogReadState {
    rows: Vec<CatalogRow>,
    material: Option<FragmentMaterial>,
    observations: Option<Vec<truth_domain::source_catalog::SourceObservationV1>>,
    assessed_at_utc_seconds: u64,
    #[serde(default)]
    page_materials: Option<Vec<FragmentMaterial>>,
}

pub async fn read_source_catalog(
    pool: &PgPool,
    request: &SourceCatalogReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourceCatalogReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(state): Json<CatalogReadState> =
        sqlx::query_scalar("SELECT pipeline.read_source_catalog_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    resolve_catalog_read(request, state, run.tenant_id)
}

fn resolve_catalog_read(
    request: &SourceCatalogReadV1,
    state: CatalogReadState,
    tenant: &str,
) -> Result<SourceCatalogReadResultV1, Failure> {
    if !matches!(
        &request.selection,
        SourceCatalogSelectionV1::ListSections { .. }
            | SourceCatalogSelectionV1::ListCorpusSections { .. }
    ) && state.page_materials.is_some()
    {
        return Err(Failure::ReceiptInvalid);
    }
    match &request.selection {
        SourceCatalogSelectionV1::ListSections {
            snapshot,
            offset,
            limit,
        } => resolve_section_page(request, state, snapshot, *offset, *limit, tenant),
        SourceCatalogSelectionV1::ListCorpusSections { after, limit } => {
            resolve_corpus_page(request, state, after.as_ref(), *limit, tenant)
        }
        SourceCatalogSelectionV1::ListObservations { .. } => {
            if state.material.is_some() || !state.rows.is_empty() {
                return Err(Failure::ReceiptInvalid);
            }
            request.observation_page(state.observations.ok_or(Failure::ReceiptInvalid)?)
        }
        SourceCatalogSelectionV1::ListSnapshots { .. } => {
            if state.material.is_some() || state.observations.is_some() {
                return Err(Failure::ReceiptInvalid);
            }
            let summaries = state
                .rows
                .iter()
                .map(|row| row.summary(&request.scope, tenant, state.assessed_at_utc_seconds))
                .collect::<Result<Vec<_>, _>>()?;
            request.page(summaries)
        }
        SourceCatalogSelectionV1::ExactSection { reference } => {
            if state.observations.is_some() {
                return Err(Failure::ReceiptInvalid);
            }
            if state.rows.is_empty() && state.material.is_none() {
                return Ok(SourceCatalogReadResultV1::SnapshotNotFound);
            }
            if state.rows.len() != 1 {
                return Err(Failure::ReceiptInvalid);
            }
            let row = &state.rows[0];
            let source = row.summary(&request.scope, tenant, state.assessed_at_utc_seconds)?;
            if source.reference.source_key != reference.source_key
                || source.reference.snapshot_ref != reference.snapshot_ref
            {
                return Err(Failure::ReceiptInvalid);
            }
            let material = state.material.ok_or(Failure::ReceiptInvalid)?;
            if let CatalogRow::Authored { summary, .. } = row {
                let authored = material.authored.as_ref().ok_or(Failure::ReceiptInvalid)?;
                if authored.summary() != *summary {
                    return Err(Failure::ReceiptInvalid);
                }
            }
            let section = resolve_section(
                &request.scope,
                reference,
                material.authored.as_ref(),
                material.captured.as_ref(),
                material.captured_hash.as_deref(),
                material.observed_at_utc_seconds,
                tenant,
            )?;
            Ok(match section {
                Some(section) => SourceCatalogReadResultV1::Found {
                    source,
                    section_content_hash: blake3::hash(section.text.as_bytes())
                        .to_hex()
                        .to_string(),
                    section,
                    next_section: row.next_section(reference),
                },
                None => SourceCatalogReadResultV1::SectionNotFound { source },
            })
        }
    }
}

fn resolve_corpus_page(
    request: &SourceCatalogReadV1,
    state: CatalogReadState,
    after: Option<&SourceCorpusCursorV1>,
    limit: u16,
    tenant: &str,
) -> Result<SourceCatalogReadResultV1, Failure> {
    let within = match after {
        Some(SourceCorpusCursorV1::WithinSnapshot { snapshot, offset }) => {
            Some((snapshot, *offset))
        }
        _ => None,
    };
    if state.rows.is_empty() {
        if within.is_some() {
            return Err(Failure::ReceiptInvalid);
        }
        if state.material.is_some()
            || state.observations.is_some()
            || state
                .page_materials
                .as_ref()
                .is_none_or(|items| !items.is_empty())
        {
            return Err(Failure::ReceiptInvalid);
        }
        return Ok(SourceCatalogReadResultV1::CorpusEnd {
            scope: request.scope.clone(),
        });
    }
    if state.rows.len() != 1 {
        return Err(Failure::ReceiptInvalid);
    }
    let summary = state.rows[0].summary(&request.scope, tenant, state.assessed_at_utc_seconds)?;
    let snapshot = summary.reference;
    let offset = if let Some((expected, offset)) = within {
        if expected != &snapshot || offset as usize >= summary.section_count {
            return Err(Failure::ReceiptInvalid);
        }
        offset
    } else {
        let non_advancing = matches!(
            after,
            Some(SourceCorpusCursorV1::AfterSnapshot { snapshot: prior }) if prior >= &snapshot
        );
        if non_advancing {
            return Err(Failure::ReceiptInvalid);
        }
        0
    };
    let SourceCatalogReadResultV1::Sections {
        source,
        sections,
        next_offset,
    } = resolve_section_page(request, state, &snapshot, offset, limit, tenant)?
    else {
        return Err(Failure::ReceiptInvalid);
    };
    let next_after = match next_offset {
        Some(offset) => SourceCorpusCursorV1::WithinSnapshot { snapshot, offset },
        None => SourceCorpusCursorV1::AfterSnapshot { snapshot },
    };
    Ok(SourceCatalogReadResultV1::CorpusSections {
        scope: request.scope.clone(),
        source,
        sections,
        next_after,
    })
}

fn resolve_section_page(
    request: &SourceCatalogReadV1,
    state: CatalogReadState,
    snapshot: &SourceSnapshotRefV1,
    offset: u32,
    limit: u16,
    tenant: &str,
) -> Result<SourceCatalogReadResultV1, Failure> {
    let materials = state.page_materials.ok_or(Failure::ReceiptInvalid)?;
    if state.observations.is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    if state.rows.is_empty() && state.material.is_none() && materials.is_empty() {
        return Ok(SourceCatalogReadResultV1::SnapshotNotFound);
    }
    if state.rows.len() != 1 {
        return Err(Failure::ReceiptInvalid);
    }
    let row = &state.rows[0];
    let source = row.summary(&request.scope, tenant, state.assessed_at_utc_seconds)?;
    if &source.reference != snapshot {
        return Err(Failure::ReceiptInvalid);
    }
    let start = offset as usize;
    if start > source.section_count {
        return Err(Failure::InvalidInput);
    }
    let end = (start + usize::from(limit)).min(source.section_count);
    let mut sections = Vec::with_capacity(end - start);
    match row {
        CatalogRow::Authored { summary, .. } => {
            let material = state.material.ok_or(Failure::ReceiptInvalid)?;
            let authored = material.authored.as_ref().ok_or(Failure::ReceiptInvalid)?;
            if authored.summary() != *summary || !materials.is_empty() {
                return Err(Failure::ReceiptInvalid);
            }
            for position in start..end {
                let reference = snapshot.fragment(position.to_string());
                sections.push(section_identity(request, &reference, &material, tenant)?);
            }
        }
        CatalogRow::Captured { section_ids, .. } => {
            if state.material.is_some() || materials.len() != end - start {
                return Err(Failure::ReceiptInvalid);
            }
            for (id, material) in section_ids[start..end].iter().zip(&materials) {
                let reference = snapshot.fragment(id.to_string());
                sections.push(section_identity(request, &reference, material, tenant)?);
            }
        }
    }
    let next_offset = if end < source.section_count {
        Some(u32::try_from(end).map_err(|_| Failure::ResultTooLarge)?)
    } else {
        None
    };
    Ok(SourceCatalogReadResultV1::Sections {
        source,
        sections,
        next_offset,
    })
}

fn section_identity(
    request: &SourceCatalogReadV1,
    reference: &truth_domain::operations::FactSourceV1,
    material: &FragmentMaterial,
    tenant: &str,
) -> Result<ExpectedSourceSectionV1, Failure> {
    let section = resolve_section(
        &request.scope,
        reference,
        material.authored.as_ref(),
        material.captured.as_ref(),
        material.captured_hash.as_deref(),
        material.observed_at_utc_seconds,
        tenant,
    )?
    .ok_or(Failure::ReceiptInvalid)?;
    Ok(ExpectedSourceSectionV1 {
        source: section.source,
        text_hash: blake3::hash(section.text.as_bytes()).to_hex().to_string(),
    })
}

pub async fn prepare_source_embeddings(
    pool: &PgPool,
    request: &PrepareSourceEmbeddingsV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<EmbeddingRequestV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(states): Json<Vec<CatalogReadState>> =
        sqlx::query_scalar("SELECT pipeline.prepare_source_embeddings_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let references: Vec<_> = request
        .documents
        .iter()
        .flat_map(|document| document.sections.iter())
        .collect();
    let reads = resolve_prepared_sections(&request.scope, references, states, run.tenant_id)?;
    request.prepare(reads, run.tenant_id)
}

fn resolve_prepared_sections(
    scope: &truth_domain::knowledge_model::KnowledgeScopeV1,
    references: Vec<&truth_domain::operations::FactSourceV1>,
    states: Vec<CatalogReadState>,
    tenant: &str,
) -> Result<Vec<SourceCatalogReadResultV1>, Failure> {
    if states.len() != references.len() {
        return Err(Failure::ReceiptInvalid);
    }
    references
        .into_iter()
        .zip(states)
        .map(|(reference, state)| {
            let read = SourceCatalogReadV1 {
                scope: scope.clone(),
                selection: SourceCatalogSelectionV1::ExactSection {
                    reference: reference.clone(),
                },
            };
            resolve_catalog_read(&read, state, tenant)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceSearchReviewRow {
    catalog: CatalogReadState,
    newest: Vec<truth_domain::source_catalog::SourceObservationV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceSearchReviewState {
    assessed_at_utc_seconds: u64,
    items: Vec<SourceSearchReviewRow>,
}

pub async fn review_source_search(
    pool: &PgPool,
    request: &SourceSearchCandidatesV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ReviewedSourceSearchV1, Failure> {
    let tenant = run.tenant_id;
    let (reads, assessed_at) = read_source_search_assessments(
        pool,
        request,
        run,
        "SELECT pipeline.review_source_search_v1($1,$2,$3,$4,$5)",
    )
    .await?;
    request.review(reads, assessed_at, tenant)
}

pub async fn review_source_search_v2(
    pool: &PgPool,
    request: &SourceSearchCandidatesV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ReviewedSourceSearchV2, Failure> {
    let tenant = run.tenant_id;
    let (reads, assessed_at) = read_source_search_assessments(
        pool,
        request,
        run,
        "SELECT pipeline.review_source_search_v2($1,$2,$3,$4,$5)",
    )
    .await?;
    ReviewSourceSearchV2::reconcile(request, reads, assessed_at, tenant)
}

async fn read_source_search_assessments(
    pool: &PgPool,
    request: &SourceSearchCandidatesV1,
    run: KnowledgeSchemaRun<'_>,
    query: &'static str,
) -> Result<(Vec<SourceAssessmentRead>, u64), Failure> {
    request.validate(run.tenant_id)?;
    let Json(state): Json<SourceSearchReviewState> = sqlx::query_scalar(query)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(run.instance)
        .fetch_one(pool)
        .await
        .map_err(db_error)?;
    let assessed_at = state.assessed_at_utc_seconds;
    let reads = resolve_source_assessments(request.assessment_requests(), state, run.tenant_id)?;
    Ok((reads, assessed_at))
}

type SourceAssessmentRead = (
    SourceCatalogReadResultV1,
    Vec<truth_domain::source_catalog::SourceObservationV1>,
);

fn resolve_source_assessments(
    requests: Vec<SourceCatalogReadV1>,
    state: SourceSearchReviewState,
    tenant: &str,
) -> Result<Vec<SourceAssessmentRead>, Failure> {
    if state.items.len() != requests.len() || state.assessed_at_utc_seconds == 0 {
        return Err(Failure::ReceiptInvalid);
    }
    requests
        .iter()
        .zip(state.items)
        .map(|(request, row)| {
            if row.catalog.assessed_at_utc_seconds != state.assessed_at_utc_seconds {
                return Err(Failure::ReceiptInvalid);
            }
            Ok((
                resolve_catalog_read(request, row.catalog, tenant)?,
                row.newest,
            ))
        })
        .collect()
}

pub async fn prepare_source_rerank(
    pool: &PgPool,
    request: &PrepareSourceRerankV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<RerankRequestV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(state): Json<SourceSearchReviewState> =
        sqlx::query_scalar("SELECT pipeline.prepare_source_rerank_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let assessed_at = state.assessed_at_utc_seconds;
    let reads = resolve_source_assessments(
        request
            .sections
            .iter()
            .map(|source| {
                truth_domain::vector_sources::exact_source_read(&request.scope, source.clone())
            })
            .collect(),
        state,
        run.tenant_id,
    )?;
    request.prepare(reads, assessed_at, run.tenant_id)
}

pub async fn commit_source_policy(
    pool: &PgPool,
    request: &SourcePolicyCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<SourcePolicyReceiptV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let recorded: Json<RecordedSourcePolicyV1> =
        sqlx::query_scalar("SELECT pipeline.commit_source_policy_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    recorded.0.validate(run.tenant_id)?;
    if recorded.0.policy != request.policy {
        return Err(Failure::ReceiptInvalid);
    }
    let receipt = SourcePolicyReceiptV1 {
        recorded: recorded.0,
        dispatch_key: dispatch_key.into(),
    };
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}

pub async fn read_source_policy(
    pool: &PgPool,
    request: &SourcePolicyReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourcePolicyReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let recorded: Option<Json<RecordedSourcePolicyV1>> =
        sqlx::query_scalar("SELECT pipeline.read_source_policy_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let Some(Json(recorded)) = recorded else {
        return Ok(SourcePolicyReadResultV1::NotFound);
    };
    recorded.validate(run.tenant_id)?;
    if !request.matches(&recorded) {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(SourcePolicyReadResultV1::Found { recorded })
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct CandidateWriteState {
    schema: Option<KnowledgeSchemaV1>,
    dictionary: Option<EntityDictionaryV1>,
    authored: Option<AuthoredSourceImportV1>,
    captured: Option<EvidenceSectionV1>,
    captured_hash: Option<String>,
    observed_at_utc_seconds: Option<u64>,
    committed: bool,
}

impl CandidateWriteState {
    fn section(
        &self,
        request: &KnowledgeCandidateCommitV1,
        tenant: &str,
    ) -> Result<Option<EvidenceSectionV1>, Failure> {
        resolve_section(
            &request.claim.scope,
            &request.claim.evidence.source,
            self.authored.as_ref(),
            self.captured.as_ref(),
            self.captured_hash.as_deref(),
            self.observed_at_utc_seconds,
            tenant,
        )
    }
}

fn resolve_section(
    scope: &truth_domain::knowledge_model::KnowledgeScopeV1,
    identity: &truth_domain::operations::FactSourceV1,
    authored: Option<&AuthoredSourceImportV1>,
    captured: Option<&EvidenceSectionV1>,
    captured_hash: Option<&str>,
    observed_at: Option<u64>,
    tenant: &str,
) -> Result<Option<EvidenceSectionV1>, Failure> {
    match (authored, captured, captured_hash) {
        (Some(material), None, None) => {
            if material.validate(tenant).is_err()
                || &material.scope != scope
                || observed_at != Some(material.observed_at_utc_seconds)
            {
                return Err(Failure::ReceiptInvalid);
            }
            let Ok(order) = identity.section_id.parse::<usize>() else {
                return Ok(None);
            };
            if order.to_string() != identity.section_id {
                return Ok(None);
            }
            let section = material.section(order);
            if section
                .as_ref()
                .is_some_and(|section| &section.source != identity)
            {
                return Err(Failure::ReceiptInvalid);
            }
            Ok(section)
        }
        (None, Some(section), Some(hash)) => {
            if &section.scope != scope
                || &section.source != identity
                || blake3::hash(section.text.as_bytes()).to_hex().as_str() != hash
            {
                return Err(Failure::ReceiptInvalid);
            }
            Ok(Some(section.clone()))
        }
        (None, None, None) => Ok(None),
        _ => Err(Failure::ReceiptInvalid),
    }
}

pub async fn commit_candidate(
    pool: &PgPool,
    request: &KnowledgeCandidateCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<KnowledgeCandidateCommitResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let query = |write: bool| {
        sqlx::query_scalar::<_, Json<CandidateWriteState>>(
            "SELECT pipeline.write_knowledge_candidate_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch_key)
        .bind(run.instance)
        .bind(write)
    };
    let mut state = query(false).fetch_one(&mut *tx).await.map_err(db_error)?.0;
    let section = state.section(request, run.tenant_id)?;
    let assessment = match request.assess(
        state.schema.as_ref(),
        state.dictionary.as_ref(),
        section.as_ref(),
        run.tenant_id,
    ) {
        Ok(assessment) => assessment,
        Err(finding) => {
            if state.committed {
                return Err(Failure::ReceiptInvalid);
            }
            tx.rollback().await.map_err(db_error)?;
            return Ok(KnowledgeCandidateCommitResultV1::Rejected { finding });
        }
    };
    if !state.committed {
        let committed = query(true).fetch_one(&mut *tx).await.map_err(db_error)?.0;
        state.committed = true;
        if committed != state {
            return Err(Failure::ReceiptInvalid);
        }
    }
    let receipt = KnowledgeCandidateReceiptV1 {
        candidate: request.clone(),
        assessment,
        dispatch_key: dispatch_key.into(),
    };
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(KnowledgeCandidateCommitResultV1::Committed { receipt })
}

pub async fn read_candidate(
    pool: &PgPool,
    request: &KnowledgeCandidateReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<KnowledgeCandidateReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let recorded: Option<Json<RecordedKnowledgeCandidateV1>> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_candidate_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let Some(Json(recorded)) = recorded else {
        return Ok(KnowledgeCandidateReadResultV1::NotFound);
    };
    recorded.validate_for(request)?;
    Ok(KnowledgeCandidateReadResultV1::Found { recorded })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpertWriteState {
    record: RecordedCandidateExpertDecisionV1,
    materials: Vec<FragmentMaterial>,
}

fn check_expert_materials(
    decision: Option<&RecordedCandidateExpertDecisionV1>,
    materials: &[FragmentMaterial],
    tenant: &str,
) -> Result<(), Failure> {
    let Some(record) = decision else {
        return if materials.is_empty() {
            Ok(())
        } else {
            Err(Failure::ReceiptInvalid)
        };
    };
    record.decision.validate(tenant)?;
    if record.decision.additional_evidence.len() != materials.len() {
        return Err(Failure::ReceiptInvalid);
    }
    for (index, (item, material)) in record
        .decision
        .additional_evidence
        .iter()
        .zip(materials)
        .enumerate()
    {
        let section = resolve_section(
            &record.decision.scope,
            &item.evidence.source,
            material.authored.as_ref(),
            material.captured.as_ref(),
            material.captured_hash.as_deref(),
            material.observed_at_utc_seconds,
            tenant,
        )?;
        let Some(section) = section else {
            eprintln!("KNOWLEDGE_EXPERT_EVIDENCE_MISSING index={index}");
            return Err(Failure::ReceiptInvalid);
        };
        if !truth_domain::knowledge_model::evidence_matches_section(&item.evidence, &section) {
            eprintln!("KNOWLEDGE_EXPERT_EVIDENCE_MISMATCH index={index}");
            return Err(Failure::ReceiptInvalid);
        }
    }
    Ok(())
}

pub async fn record_candidate_expert_decision(
    pool: &PgPool,
    request: &CandidateExpertDecisionV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<RecordedCandidateExpertDecisionV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let stored: Json<ExpertWriteState> = sqlx::query_scalar(
        "SELECT pipeline.record_candidate_expert_decision_v1($1,$2,$3,$4,$5,$6)",
    )
    .bind(run.run_id)
    .bind(run.parent_run)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .bind(dispatch_key)
    .bind(run.instance)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    stored.0.record.validate_for(request, dispatch_key)?;
    check_expert_materials(Some(&stored.0.record), &stored.0.materials, run.tenant_id)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(stored.0.record)
}

pub async fn query_expert_decisions(
    pool: &PgPool,
    request: &ExpertDecisionQueryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ExpertDecisionPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let records: Json<Vec<RecordedCandidateExpertDecisionV1>> =
        sqlx::query_scalar("SELECT pipeline.query_candidate_expert_decisions_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    request.page(records.0, run.tenant_id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdmissibilityReadState {
    candidate: Option<KnowledgeCandidateCommitV1>,
    candidate_receipt_valid: bool,
    basis: Option<CandidateWriteState>,
    current_schema_revision: Option<u64>,
    current_dictionary_revision: Option<u64>,
    decision: Option<RecordedCandidateExpertDecisionV1>,
    additional_materials: Vec<FragmentMaterial>,
    policy: Option<RecordedSourcePolicyV1>,
    evaluated_at_utc_seconds: u64,
}

pub async fn read_admissibility(
    pool: &PgPool,
    request: &KnowledgeAdmissibilityRequestV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<KnowledgeAdmissibilityReportV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(state): Json<AdmissibilityReadState> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_admissibility_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    evaluate_admissibility_state(request, state, run.tenant_id)
}

fn evaluate_admissibility_state(
    request: &KnowledgeAdmissibilityRequestV1,
    state: AdmissibilityReadState,
    tenant: &str,
) -> Result<KnowledgeAdmissibilityReportV1, Failure> {
    if !state.candidate_receipt_valid {
        return Err(Failure::ReceiptInvalid);
    }
    check_expert_materials(state.decision.as_ref(), &state.additional_materials, tenant)?;
    let (assessment, observed_at) = match (&state.candidate, &state.basis) {
        (Some(candidate), Some(basis)) => {
            let section = basis.section(candidate, tenant)?;
            (
                Some(candidate.assess(
                    basis.schema.as_ref(),
                    basis.dictionary.as_ref(),
                    section.as_ref(),
                    tenant,
                )),
                basis.observed_at_utc_seconds,
            )
        }
        (None, None) => (None, None),
        _ => return Err(Failure::ReceiptInvalid),
    };
    assess_admissibility(
        request,
        AdmissibilityBasisV1 {
            candidate: state.candidate,
            assessment,
            current_schema_revision: state.current_schema_revision,
            current_dictionary_revision: state.current_dictionary_revision,
            decision: state.decision,
            policy: state.policy,
            observed_at_utc_seconds: observed_at,
            evaluated_at_utc_seconds: state.evaluated_at_utc_seconds,
        },
        tenant,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifiedWriteState {
    receipt: Option<VerifiedKnowledgeReceiptV1>,
    admission: Option<AdmissibilityReadState>,
    edition: Option<truth_domain::knowledge_editions::Edition>,
    competitors: Vec<VerifiedCompetitor>,
}

pub async fn commit_verified_knowledge(
    pool: &PgPool,
    request: &VerifiedKnowledgeCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<VerifiedKnowledgeCommitResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let query = |write: bool| {
        sqlx::query_scalar::<_, Json<VerifiedWriteState>>(
            "SELECT pipeline.write_verified_knowledge_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch_key)
        .bind(run.instance)
        .bind(write)
    };
    let state = query(false).fetch_one(&mut *tx).await.map_err(db_error)?.0;
    if let Some(receipt) = state.receipt {
        receipt.validate_for(request, dispatch_key)?;
        tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
        return Ok(VerifiedKnowledgeCommitResultV1::Committed { receipt });
    }
    let expected_basis = if let Some(admission_request) = request.admission_request() {
        let admission = state.admission.ok_or(Failure::ReceiptInvalid)?;
        let candidate = admission.candidate.clone();
        let schema = admission
            .basis
            .as_ref()
            .and_then(|basis| basis.schema.clone());
        let report = evaluate_admissibility_state(&admission_request, admission, run.tenant_id)?;
        let VerifiedKnowledgeChangeV1::Confirm {
            source_policy_revision,
            ..
        } = request.change
        else {
            return Err(Failure::ReceiptInvalid);
        };
        let mut findings = Vec::new();
        if report.policy.as_ref().map(|record| record.policy.revision)
            != Some(source_policy_revision)
        {
            findings.push(VerifiedKnowledgeFindingV1::SourcePolicyChanged);
        }
        if report.basis_eligible() {
            findings.extend(assess_verified_competitors(
                schema.as_ref().ok_or(Failure::ReceiptInvalid)?,
                candidate.as_ref().ok_or(Failure::ReceiptInvalid)?,
                state.edition.as_ref(),
                &state.competitors,
                run.tenant_id,
            )?);
        }
        if !report.basis_eligible() || !findings.is_empty() {
            tx.rollback().await.map_err(db_error)?;
            return Ok(VerifiedKnowledgeCommitResultV1::Held { report, findings });
        }
        let candidate = candidate.ok_or(Failure::ReceiptInvalid)?;
        let policy = report.policy.ok_or(Failure::ReceiptInvalid)?.policy;
        Some(VerifiedKnowledgeBasisRefV1 {
            schema_key: candidate.claim.schema_key,
            schema_revision: candidate.claim.schema_revision,
            dictionary_revision: candidate.dictionary_revision,
            source: policy.source,
            source_policy_revision,
        })
    } else {
        if state.admission.is_some() || !state.competitors.is_empty() {
            return Err(Failure::ReceiptInvalid);
        }
        None
    };
    let committed = query(true).fetch_one(&mut *tx).await.map_err(db_error)?.0;
    let receipt = committed.receipt.ok_or(Failure::ReceiptInvalid)?;
    receipt.validate_for(request, dispatch_key)?;
    if receipt.basis != expected_basis {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(VerifiedKnowledgeCommitResultV1::Committed { receipt })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedReadState {
    // Supplied only by the graph projections, never by a caller.
    #[serde(default)]
    policy_edition: Option<truth_domain::knowledge_editions::Edition>,
    receipt: VerifiedKnowledgeReceiptV1,
    latest_revision: u64,
    superseded_by_revision: Option<u64>,
    candidate: Option<KnowledgeCandidateCommitV1>,
    candidate_receipt_valid: bool,
    basis: Option<CandidateWriteState>,
    decision: Option<RecordedCandidateExpertDecisionV1>,
    additional_materials: Vec<FragmentMaterial>,
    policy: Option<RecordedSourcePolicyV1>,
    current_admission: Option<AdmissibilityReadState>,
    evaluated_date_utc: CalendarDateV1,
}

pub async fn read_verified_knowledge(
    pool: &PgPool,
    request: &VerifiedKnowledgeReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<VerifiedKnowledgeReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let state: Option<Json<VerifiedReadState>> =
        sqlx::query_scalar("SELECT pipeline.read_verified_knowledge_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let Some(Json(state)) = state else {
        return Ok(VerifiedKnowledgeReadResultV1::NotFound);
    };
    Ok(VerifiedKnowledgeReadResultV1::Found {
        record: verified_record(request, state, run.tenant_id)?,
    })
}

pub(super) fn verified_graph_record(
    scope: &truth_domain::knowledge_model::KnowledgeScopeV1,
    mut state: VerifiedReadState,
    tenant: &str,
) -> Result<
    (
        VerifiedKnowledgeRecordV1,
        Option<truth_domain::knowledge_editions::Edition>,
    ),
    Failure,
> {
    let request = VerifiedKnowledgeReadV1 {
        scope: scope.clone(),
        claim_key: state.receipt.commit.claim_key.clone(),
        selection: VerifiedKnowledgeSelectionV1::Exact {
            revision: state.receipt.commit.revision,
        },
    };
    request.validate(tenant)?;
    let edition = state.policy_edition.take();
    Ok((verified_record(&request, state, tenant)?, edition))
}

pub fn verified_record(
    request: &VerifiedKnowledgeReadV1,
    state: VerifiedReadState,
    tenant: &str,
) -> Result<VerifiedKnowledgeRecordV1, Failure> {
    let receipt = state.receipt;
    let commit = &receipt.commit;
    commit.validate(tenant)?;
    receipt.validate_for(commit, &receipt.dispatch_key)?;
    if commit.scope != request.scope
        || commit.claim_key != request.claim_key
        || !state.candidate_receipt_valid
        || !state.evaluated_date_utc.is_valid()
        || state.latest_revision < commit.revision
        || state.superseded_by_revision
            != (commit.revision < state.latest_revision).then_some(commit.revision + 1)
        || match request.selection {
            VerifiedKnowledgeSelectionV1::Current => commit.revision != state.latest_revision,
            VerifiedKnowledgeSelectionV1::Exact { revision } => commit.revision != revision,
            VerifiedKnowledgeSelectionV1::AsOf { utc_seconds } => {
                receipt.recorded_at_utc_seconds > utc_seconds
            }
        }
    {
        return Err(Failure::ReceiptInvalid);
    }
    check_expert_materials(state.decision.as_ref(), &state.additional_materials, tenant)?;
    let evidence = match commit.change {
        VerifiedKnowledgeChangeV1::Confirm {
            candidate_revision,
            decision_revision,
            source_policy_revision,
        } => {
            let candidate = state.candidate.ok_or(Failure::ReceiptInvalid)?;
            let basis = state.basis.ok_or(Failure::ReceiptInvalid)?;
            let decision = state.decision.ok_or(Failure::ReceiptInvalid)?;
            let policy = state.policy.ok_or(Failure::ReceiptInvalid)?;
            let refs = receipt.basis.as_ref().ok_or(Failure::ReceiptInvalid)?;
            candidate.validate(tenant)?;
            decision.decision.validate(tenant)?;
            decision.validate_for(&decision.decision, &decision.dispatch_key)?;
            policy.validate(tenant)?;
            let section = basis.section(&candidate, tenant)?;
            let assessment = candidate
                .assess(
                    basis.schema.as_ref(),
                    basis.dictionary.as_ref(),
                    section.as_ref(),
                    tenant,
                )
                .map_err(|_| Failure::ReceiptInvalid)?;
            let source_key = &candidate.claim.evidence.source.source_key;
            let source = match source_key.strip_prefix("authored:") {
                Some(key) => {
                    truth_domain::source_policy::PolicySourceV1::Authored { key: key.into() }
                }
                None => truth_domain::source_policy::PolicySourceV1::Captured {
                    key: source_key.clone(),
                },
            };
            if candidate.claim.scope != request.scope
                || candidate.claim.claim_key != request.claim_key
                || candidate.revision != candidate_revision
                || candidate.claim.schema_key != refs.schema_key
                || candidate.claim.schema_revision != refs.schema_revision
                || candidate.dictionary_revision != refs.dictionary_revision
                || decision.decision.scope != request.scope
                || decision.decision.claim_key != request.claim_key
                || decision.decision.candidate_revision != candidate_revision
                || decision.decision.decision_revision != decision_revision
                || decision.decision.conclusion
                    != truth_domain::knowledge_candidate_store::ExpertConclusionV1::Confirm
                || policy.policy.scope != request.scope
                || policy.policy.source != refs.source
                || source != refs.source
                || policy.policy.revision != source_policy_revision
                || assessment.status != ClaimAssessmentStatusV1::StructurallyValid
            {
                return Err(Failure::ReceiptInvalid);
            }
            Some(VerifiedKnowledgeEvidenceV1 {
                candidate,
                decision,
                source_policy: policy,
                observed_at_utc_seconds: basis
                    .observed_at_utc_seconds
                    .ok_or(Failure::ReceiptInvalid)?,
            })
        }
        VerifiedKnowledgeChangeV1::Revoke => {
            if state.candidate.is_some()
                || state.basis.is_some()
                || state.decision.is_some()
                || state.policy.is_some()
            {
                return Err(Failure::ReceiptInvalid);
            }
            None
        }
    };
    let (use_state, current_assessment) = match (&evidence, request.selection) {
        (None, _) => {
            if state.current_admission.is_some() {
                return Err(Failure::ReceiptInvalid);
            }
            (VerifiedKnowledgeUseV1::Revoked, None)
        }
        (Some(evidence), VerifiedKnowledgeSelectionV1::Current) => {
            let admission_request = commit.admission_request().ok_or(Failure::ReceiptInvalid)?;
            let report = evaluate_admissibility_state(
                &admission_request,
                state.current_admission.ok_or(Failure::ReceiptInvalid)?,
                tenant,
            )?;
            let assessment = CurrentKnowledgeAssessmentV1 {
                source_policy_changed: report.policy.as_ref().map(|p| p.policy.revision)
                    != Some(evidence.source_policy.policy.revision),
                outside_validity: !validity_contains(
                    &evidence.candidate.claim.validity,
                    state.evaluated_date_utc,
                ),
                evaluated_date_utc: state.evaluated_date_utc,
                report,
            };
            let use_state = if assessment.usable() {
                VerifiedKnowledgeUseV1::CurrentEligible
            } else {
                VerifiedKnowledgeUseV1::CurrentHeld
            };
            (use_state, Some(assessment))
        }
        (Some(_), _) => {
            if state.current_admission.is_some() {
                return Err(Failure::ReceiptInvalid);
            }
            (VerifiedKnowledgeUseV1::Historical, None)
        }
    };
    let mut record = VerifiedKnowledgeRecordV1 {
        receipt,
        evidence,
        latest_revision: state.latest_revision,
        superseded_by_revision: state.superseded_by_revision,
        use_state,
        current_assessment,
        editorial_reference: None,
    };
    record.editorial_reference = record.current_editorial_reference()?;
    Ok(record)
}

pub async fn search_verified_knowledge(
    pool: &PgPool,
    request: &VerifiedKnowledgeSearchV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<VerifiedKnowledgeSearchPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let Json(states): Json<Vec<VerifiedReadState>> =
        sqlx::query_scalar("SELECT pipeline.search_verified_knowledge_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    if states.len() > usize::from(request.limit) + 1 {
        return Err(Failure::ReceiptInvalid);
    }
    let mut hits = Vec::with_capacity(states.len());
    for state in states {
        let read = VerifiedKnowledgeReadV1 {
            scope: request.scope.clone(),
            claim_key: state.receipt.commit.claim_key.clone(),
            selection: request.selection.into(),
        };
        read.validate(run.tenant_id)?;
        let record = verified_record(&read, state, run.tenant_id)?;
        let claim = record
            .evidence
            .ok_or(Failure::ReceiptInvalid)?
            .candidate
            .claim;
        if !request.matches(&claim) {
            return Err(Failure::ReceiptInvalid);
        }
        hits.push(VerifiedKnowledgeSearchHitV1 {
            claim_key: claim.claim_key,
            verified_revision: record.receipt.commit.revision,
            schema_key: claim.schema_key,
            subject: claim.subject,
            predicate_key: claim.predicate_key,
            value: claim.value,
            applicability: claim.applicability,
            validity: claim.validity,
            use_state: record.use_state,
        });
    }
    request.page(hits)
}

pub async fn commit_research_question(
    pool: &PgPool,
    request: &ResearchQuestionCommitV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<ResearchQuestionCommitResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let result: Json<ResearchQuestionCommitResultV1> =
        sqlx::query_scalar("SELECT pipeline.commit_research_question_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    result
        .0
        .validate_for(request, dispatch_key, run.tenant_id)?;
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(result.0)
}

pub async fn query_research_questions(
    pool: &PgPool,
    request: &ResearchQuestionQueryV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ResearchQuestionPageV1, Failure> {
    request.validate(run.tenant_id)?;
    let records: Json<Vec<RecordedResearchQuestionV1>> =
        sqlx::query_scalar("SELECT pipeline.query_research_questions_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    request.page(records.0, run.tenant_id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FragmentMaterial {
    authored: Option<AuthoredSourceImportV1>,
    captured: Option<EvidenceSectionV1>,
    captured_hash: Option<String>,
    observed_at_utc_seconds: Option<u64>,
}

impl FragmentMaterial {
    /// Resolve the exact stored fragment using the same rules as expert evidence.
    pub fn resolve(
        &self,
        scope: &truth_domain::knowledge_model::KnowledgeScopeV1,
        identity: &truth_domain::operations::FactSourceV1,
        tenant: &str,
    ) -> Result<Option<EvidenceSectionV1>, Failure> {
        resolve_section(
            scope,
            identity,
            self.authored.as_ref(),
            self.captured.as_ref(),
            self.captured_hash.as_deref(),
            self.observed_at_utc_seconds,
            tenant,
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FragmentDecisionState {
    record: RecordedSourceFragmentDecisionV1,
    material: FragmentMaterial,
}

impl FragmentDecisionState {
    fn section(&self, tenant: &str) -> Result<Option<EvidenceSectionV1>, Failure> {
        resolve_section(
            &self.record.decision.scope,
            &self.record.decision.evidence.source,
            self.material.authored.as_ref(),
            self.material.captured.as_ref(),
            self.material.captured_hash.as_deref(),
            self.material.observed_at_utc_seconds,
            tenant,
        )
    }
}

pub async fn record_source_fragment_decision(
    pool: &PgPool,
    request: &SourceFragmentDecisionV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<SourceFragmentDecisionResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let Json(state): Json<FragmentDecisionState> =
        sqlx::query_scalar("SELECT pipeline.record_source_fragment_decision_v1($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(dispatch_key)
            .bind(run.instance)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    state.record.validate(run.tenant_id)?;
    if &state.record.decision != request || state.record.dispatch_key != dispatch_key {
        return Err(Failure::ReceiptInvalid);
    }
    let Some(section) = state.section(run.tenant_id)? else {
        tx.rollback().await.map_err(db_error)?;
        return Ok(SourceFragmentDecisionResultV1::SectionNotFound);
    };
    if !request.matches_section(&section) {
        tx.rollback().await.map_err(db_error)?;
        return Ok(SourceFragmentDecisionResultV1::EvidenceMismatch);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(SourceFragmentDecisionResultV1::Recorded {
        record: state.record,
    })
}

pub async fn read_source_fragment_decision(
    pool: &PgPool,
    request: &SourceFragmentDecisionReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourceFragmentDecisionReadResultV1, Failure> {
    request.validate(run.tenant_id)?;
    let state: Option<Json<FragmentDecisionState>> =
        sqlx::query_scalar("SELECT pipeline.read_source_fragment_decision_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let Some(Json(state)) = state else {
        return Ok(SourceFragmentDecisionReadResultV1::NotFound);
    };
    state.record.validate(run.tenant_id)?;
    let decision = &state.record.decision;
    if decision.scope != request.scope
        || decision.decision_key != request.decision_key
        || matches!(request.version, truth_domain::knowledge_schema_store::KnowledgeSchemaVersionV1::Exact { revision }
            if decision.revision != revision)
        || !state
            .section(run.tenant_id)?
            .as_ref()
            .is_some_and(|section| decision.matches_section(section))
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(SourceFragmentDecisionReadResultV1::Found {
        record: state.record,
    })
}

/// Read the immutable computation receipt without opening a connection to
/// Qdrant or invoking a provider. Verify the exact original request as well.
pub async fn read_source_matrix(
    pool: &PgPool,
    request: &SourceMatrixReadV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourceMatrixReadResultV1, Failure> {
    use truth_domain::operation_owner_schema_json::{
        decode_source_matrix, decode_source_matrix_report,
    };
    request.validate(run.tenant_id)?;
    let revisions = request.revisions();
    let rows: Vec<(String, Vec<u8>, Vec<u8>, Uuid, String)> =
        sqlx::query_as("SELECT * FROM pipeline.read_source_matrix_revision_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_all(pool)
            .await
            .map_err(db_error)?;
    let mut reports = std::collections::BTreeMap::new();
    for (revision, original, bytes, computation_run_id, dispatch_key) in rows {
        let original =
            decode_source_matrix(&original, run.tenant_id).map_err(|_| Failure::ReceiptInvalid)?;
        let report = decode_source_matrix_report(&bytes, &original, run.tenant_id)
            .map_err(|_| Failure::ReceiptInvalid)?;
        if report.scope != request.scope
            || report.analysis_revision != revision
            || !revisions.contains(&revision.as_str())
            || computation_run_id.is_nil()
            || dispatch_key.len() != 64
            || !dispatch_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || reports
                .insert(revision, (report, computation_run_id, dispatch_key))
                .is_some()
        {
            return Err(Failure::ReceiptInvalid);
        }
    }
    let missing_revisions: Vec<String> = revisions
        .into_iter()
        .filter(|revision| !reports.contains_key(*revision))
        .map(str::to_owned)
        .collect();
    match &request.selection {
        SourceMatrixSelectionV1::Exact { analysis_revision } => {
            match reports.remove(analysis_revision) {
                None => Ok(SourceMatrixReadResultV1::NotFound),
                Some((report, computation_run_id, dispatch_key)) => {
                    Ok(SourceMatrixReadResultV1::Found {
                        report: Box::new(report),
                        computation_run_id,
                        dispatch_key,
                    })
                }
            }
        }
        SourceMatrixSelectionV1::Compare {
            analysis_revision,
            previous_revision,
        } => {
            if !missing_revisions.is_empty() {
                return Ok(SourceMatrixReadResultV1::ComparisonNotFound { missing_revisions });
            }
            let previous = &reports[previous_revision].0;
            let current = &reports[analysis_revision].0;
            let comparison =
                compare_matrix_revisions(previous, current).map_err(|_| Failure::InvalidInput)?;
            Ok(SourceMatrixReadResultV1::Compared {
                comparison: Box::new(comparison),
            })
        }
        SourceMatrixSelectionV1::Assemble { corpus, .. } => {
            if !missing_revisions.is_empty() {
                return Ok(SourceMatrixReadResultV1::AssemblyNotFound { missing_revisions });
            }
            let progress = corpus
                .assemble(run.tenant_id, reports.values().map(|(report, _, _)| report))
                .map_err(|_| Failure::ReceiptInvalid)?;
            Ok(SourceMatrixReadResultV1::Assembled {
                progress: Box::new(progress),
            })
        }
    }
}

pub(super) fn db_error(error: sqlx::Error) -> Failure {
    if let Some(db) = error.as_database_error() {
        // Do not log SQL, bound inputs, source material or credentials.
        // SQLSTATE distinguishes a server defect from a business refusal.
        eprintln!(
            "KNOWLEDGE_PG_SQLSTATE={}",
            db.code().as_deref().unwrap_or("unknown")
        );
        return match db.code().as_deref() {
            Some("AV001" | "42501") => Failure::AdmissionDenied,
            Some("P0002") => Failure::GovernancePending,
            Some("AV005" | "23505") => Failure::RevisionConflict,
            Some("AV003") => Failure::ReceiptInvalid,
            Some("AV004") => Failure::ResultTooLarge,
            _ => Failure::PersistenceUnavailable,
        };
    }
    match error {
        sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => {
            eprintln!("KNOWLEDGE_PG_RESULT_DECODE_FAILED");
            Failure::ReceiptInvalid
        }
        _ => {
            eprintln!("KNOWLEDGE_PG_TRANSPORT_OR_QUERY_FAILED");
            Failure::PersistenceUnavailable
        }
    }
}
