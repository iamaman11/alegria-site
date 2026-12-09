//! Prepare peer embedding inputs from a verified immutable demand page.
//! This is an authoring transform, not an authority to run an effect.
use dataforseo_contracts::demand::{DemandResultPageV1, DemandRunPageRequestV1, DemandRunPageV1};
use operation_protocol::owner_content_hash;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use truth_domain::knowledge_model::KnowledgeScopeV1;
use truth_domain::vector_embedding_contract::{
    EmbeddingCorpusV1, EmbeddingDimensionV1, EmbeddingFailureV1, EmbeddingModeV1, EmbeddingModelV1,
    EmbeddingProfileV1, EmbeddingRequestV1, EmbeddingTextV1, MAX_EMBEDDING_ITEMS,
};

/// Target site and explicit general-text model. The tenant is inherited
/// from the authenticated demand page rather than selected by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandPeerTargetV1 {
    pub site_key: String,
    pub topic_key: String,
    pub model: EmbeddingModelV1,
    pub dimension: EmbeddingDimensionV1,
}

impl DemandPeerTargetV1 {
    pub fn valid_model(&self) -> bool {
        matches!(
            self.model,
            EmbeddingModelV1::Voyage4Large
                | EmbeddingModelV1::Voyage4
                | EmbeddingModelV1::Voyage4Lite
        )
    }
}

/// Row offset in the accompanying immutable verified demand page archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DemandPeerMemberV1 {
    pub item_key: String,
    pub row_offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparedDemandPeerBatchV1 {
    /// None for an empty page: never request inference on an empty corpus.
    pub embedding_request: Option<EmbeddingRequestV1>,
    pub members: Vec<DemandPeerMemberV1>,
}

/// Call only after the trusted operator verifies the archive and History.
/// The shape check is not independent proof of those authorities.
pub fn prepare_demand_peer_batch(
    page: &DemandRunPageV1,
    locator: &DemandRunPageRequestV1,
    target: &DemandPeerTargetV1,
) -> Result<PreparedDemandPeerBatchV1, EmbeddingFailureV1> {
    use EmbeddingFailureV1 as Failure;
    if !page.matches_request(locator) {
        return Err(Failure::ReceiptInvalid);
    }
    if locator.demand_page.limit as usize > MAX_EMBEDDING_ITEMS {
        return Err(Failure::BudgetExceeded);
    }
    if !target.valid_model() {
        return Err(Failure::InvalidProfile);
    }
    let rows = match &page.page {
        DemandResultPageV1::Ideas { page, .. } | DemandResultPageV1::Metrics { page, .. } => page,
    };
    let tenant = &rows.evidence.target.scope.tenant_id;
    let scope = KnowledgeScopeV1 {
        tenant_id: tenant.clone(),
        site_key: target.site_key.clone(),
        topic_key: target.topic_key.clone(),
    };
    if !scope.valid_for(tenant) {
        return Err(Failure::InvalidScope);
    }
    let mut items = Vec::with_capacity(rows.rows.len());
    let mut members = Vec::with_capacity(rows.rows.len());
    for (index, row) in rows.rows.iter().enumerate() {
        let row_offset = rows
            .offset
            .checked_add(index as u32)
            .ok_or(Failure::ReceiptInvalid)?;
        // Bind the immutable archive, the original run and the exact row.
        // Overlapping reads of one row yield the same key; repeated phrases
        // in distinct observations retain distinct keys.
        let bytes = serde_json::to_vec(&(
            "demand-peer-row-v1",
            page.canonical_run_id,
            &rows.archive,
            row_offset,
            row,
        ))
        .map_err(|_| Failure::ReceiptInvalid)?;
        let item_key = owner_content_hash(&bytes);
        items.push(EmbeddingTextV1 {
            key: item_key.clone(),
            text: row.keyword.clone(),
            source: None,
        });
        members.push(DemandPeerMemberV1 {
            item_key,
            row_offset,
        });
    }
    let embedding_request = if items.is_empty() {
        None
    } else {
        let request = EmbeddingRequestV1 {
            scope,
            profile: EmbeddingProfileV1 {
                model: target.model,
                dimension: target.dimension,
                mode: EmbeddingModeV1::Peer,
            },
            corpus: EmbeddingCorpusV1::Text { items },
        };
        request.identities(tenant)?;
        Some(request)
    };
    Ok(PreparedDemandPeerBatchV1 {
        embedding_request,
        members,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dataforseo_contracts::demand::{
        DemandArchiveRefV1, DemandEvidenceV1, DemandModeV1, DemandMonthV1, DemandPageRequestV1,
        DemandPeriodV1, DemandRowsPageV1, DemandRunPageStatusV1, DemandTargetV1,
        KeywordDemandRowV1,
    };
    use operation_protocol::RunScope;

    fn fixture() -> (DemandRunPageV1, DemandRunPageRequestV1, DemandPeerTargetV1) {
        let run = "11111111-1111-4111-8111-111111111111";
        let locator = DemandRunPageRequestV1 {
            canonical_run_id: run.parse().unwrap(),
            demand_page: DemandPageRequestV1 {
                offset: 0,
                limit: 2,
            },
        };
        let row = KeywordDemandRowV1 {
            keyword: "дубовый стол".into(),
            corrected_keyword: None,
            estimated_monthly_searches: Some(100),
            paid_competition: None,
            paid_competition_index: None,
            cpc_usd_micros: None,
            monthly_searches: None,
        };
        let page = DemandRunPageV1 {
            status: DemandRunPageStatusV1::VerifiedDemandPage,
            canonical_run_id: locator.canonical_run_id,
            parent_workflow_run_id: "22222222-2222-4222-8222-222222222222".parse().unwrap(),
            page: DemandResultPageV1::Ideas {
                seed_keywords: vec!["стол".into()],
                page: DemandRowsPageV1 {
                    archive: DemandArchiveRefV1 {
                        admission_id: "33333333-3333-4333-8333-333333333333".parse().unwrap(),
                        dispatch_execution_key: "a".repeat(64),
                        raw_bytes: 128,
                        normalized_bytes: 256,
                        normalized_hash: "b".repeat(64),
                    },
                    evidence: DemandEvidenceV1 {
                        schema_revision: dataforseo_contracts::SCHEMA_REVISION,
                        target: DemandTargetV1 {
                            scope: RunScope {
                                tenant_id: "tenant".into(),
                                run_id: run.into(),
                            },
                            location_code: 2643,
                            language_code: "ru".into(),
                            search_partners: false,
                            period: DemandPeriodV1 {
                                from: DemandMonthV1 {
                                    year: 2026,
                                    month: 1,
                                },
                                through: DemandMonthV1 {
                                    year: 2026,
                                    month: 2,
                                },
                            },
                            max_cost_usd_micros: 10_000,
                            mode: DemandModeV1::Standard,
                        },
                        provider_task_id: "44444444-4444-4444-8444-444444444444".parse().unwrap(),
                        input_hash: "c".repeat(64),
                        provider_response_hash: "d".repeat(64),
                        provider_reported_cost_usd_micros: 100,
                        provider_result_count: 2,
                    },
                    offset: 0,
                    next_offset: None,
                    rows: vec![row.clone(), row],
                },
            },
        };
        let target = DemandPeerTargetV1 {
            site_key: "catalog".into(),
            topic_key: "furniture".into(),
            model: EmbeddingModelV1::Voyage4Large,
            dimension: EmbeddingDimensionV1::D1024,
        };
        (page, locator, target)
    }

    #[test]
    fn exact_observations_keep_distinct_stable_keys() {
        let (page, locator, target) = fixture();
        let batch = prepare_demand_peer_batch(&page, &locator, &target).unwrap();
        let request = batch.embedding_request.as_ref().unwrap();
        assert_eq!(request.scope.tenant_id, "tenant");
        assert_eq!(request.profile.mode, EmbeddingModeV1::Peer);
        let identities = request.identities("tenant").unwrap();
        assert_eq!(identities.len(), 2);
        assert_ne!(identities[0].key, identities[1].key);
        assert_eq!(identities[0].text_hash, identities[1].text_hash);
        assert_eq!(batch.members[0].item_key, identities[0].key);
        assert_eq!(batch.members[1].row_offset, 1);
        assert_eq!(
            batch,
            prepare_demand_peer_batch(&page, &locator, &target).unwrap()
        );
    }

    #[test]
    fn overlapping_pages_preserve_exact_row_identity() {
        let (mut page, mut locator, target) = fixture();
        let all = prepare_demand_peer_batch(&page, &locator, &target).unwrap();
        locator.demand_page.offset = 1;
        locator.demand_page.limit = 1;
        let DemandResultPageV1::Ideas { page: rows, .. } = &mut page.page else {
            panic!("expected ideas");
        };
        rows.offset = 1;
        rows.rows.remove(0);
        let last = prepare_demand_peer_batch(&page, &locator, &target).unwrap();
        assert_eq!(last.members, all.members[1..]);
        let DemandResultPageV1::Ideas { page: rows, .. } = &mut page.page else {
            panic!("expected ideas");
        };
        rows.rows[0].estimated_monthly_searches = Some(101);
        let changed = prepare_demand_peer_batch(&page, &locator, &target).unwrap();
        assert_ne!(last.members[0].item_key, changed.members[0].item_key);
    }

    #[test]
    fn refuses_wrong_locator_profile_or_batch_size_and_handles_empty_page() {
        let (mut page, mut locator, mut target) = fixture();
        locator.demand_page.limit = 17;
        assert_eq!(
            prepare_demand_peer_batch(&page, &locator, &target),
            Err(EmbeddingFailureV1::BudgetExceeded)
        );
        locator.demand_page.limit = 2;
        target.model = EmbeddingModelV1::VoyageContext4;
        assert_eq!(
            prepare_demand_peer_batch(&page, &locator, &target),
            Err(EmbeddingFailureV1::InvalidProfile)
        );
        target.model = EmbeddingModelV1::Voyage4;
        locator.demand_page.offset = 2;
        assert_eq!(
            prepare_demand_peer_batch(&page, &locator, &target),
            Err(EmbeddingFailureV1::ReceiptInvalid)
        );
        let DemandResultPageV1::Ideas { page: rows, .. } = &mut page.page else {
            panic!("expected ideas");
        };
        rows.offset = 2;
        rows.rows.clear();
        let batch = prepare_demand_peer_batch(&page, &locator, &target).unwrap();
        assert!(batch.embedding_request.is_none());
        assert!(batch.members.is_empty());
    }
}
