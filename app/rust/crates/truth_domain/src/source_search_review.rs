//! Reconcile ranked locators against the authoritative source catalog.
use std::collections::BTreeMap;

use operation_protocol::{Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::source_catalog::{
    SourceCatalogReadResultV1, SourceObservationV1, SourceSnapshotSummaryV1,
};
use crate::vector_sources::{ReviewSourceSearch, ReviewedSourceSearchV1, SourceSearchCandidatesV1};

const MAX_QUOTE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSearchQuoteV2 {
    pub candidate_index: usize,
    pub source: SourceSnapshotSummaryV1,
    pub quote: String,
    pub section_content_hash: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub section_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceContentGroupV2 {
    pub snapshot_content_hash: String,
    pub candidate_indices: Vec<usize>,
    pub source_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceReviewCoverageV2 {
    SuppliedCandidates,
    RequestedIndexSections,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewedSourceSearchV2 {
    pub review: ReviewedSourceSearchV1,
    pub coverage: SourceReviewCoverageV2,
    pub quotes: Vec<SourceSearchQuoteV2>,
    /// Grouped by the authority's exact snapshot content digest. Separate
    /// provenance is preserved for each accepted candidate in a group.
    pub content_groups: Vec<SourceContentGroupV2>,
}

pub struct ReviewSourceSearchV2;

impl Operation for ReviewSourceSearchV2 {
    type Input = SourceSearchCandidatesV1;
    type Output = ReviewedSourceSearchV2;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = ReviewSourceSearch::contract();
        contract.reference = OperationRef {
            id: "evidence.sources.review_search".into(),
            revision: 2,
        };
        for schema in contract.outputs.values_mut() {
            schema.revision = 2;
        }
        contract
    }
}

impl ReviewSourceSearchV2 {
    pub fn reconcile(
        candidates: &SourceSearchCandidatesV1,
        reads: Vec<(SourceCatalogReadResultV1, Vec<SourceObservationV1>)>,
        assessed_at: u64,
        tenant: &str,
    ) -> Result<ReviewedSourceSearchV2, Failure> {
        let review = candidates.review_catalog(&reads, assessed_at, tenant)?;
        let mut groups = BTreeMap::<String, usize>::new();
        let mut content_groups: Vec<SourceContentGroupV2> = Vec::new();
        let mut distinct_sources = std::collections::BTreeSet::new();
        let mut quotes = Vec::with_capacity(review.accepted_count);
        for (index, (assessment, (read, _))) in review.assessments.iter().zip(reads).enumerate() {
            if assessment.exclusion.is_some() {
                continue;
            }
            let SourceCatalogReadResultV1::Found {
                source,
                section,
                section_content_hash,
                ..
            } = read
            else {
                return Err(Failure::ReceiptInvalid);
            };
            let group_index = *groups
                .entry(source.content_hash.clone())
                .or_insert_with(|| {
                    content_groups.push(SourceContentGroupV2 {
                        snapshot_content_hash: source.content_hash.clone(),
                        candidate_indices: Vec::new(),
                        source_count: 0,
                    });
                    content_groups.len() - 1
                });
            let group = &mut content_groups[group_index];
            group.candidate_indices.push(index);
            if distinct_sources.insert((group_index, source.reference.source_key.clone())) {
                group.source_count += 1;
            }
            let byte_end = section
                .text
                .floor_char_boundary(MAX_QUOTE_BYTES.min(section.text.len()));
            quotes.push(SourceSearchQuoteV2 {
                candidate_index: index,
                source,
                quote: section.text[..byte_end].into(),
                section_content_hash,
                byte_start: 0,
                byte_end,
                section_bytes: section.text.len(),
            });
        }
        let coverage = if candidates.score_kind
            == crate::vector_sources::SourceVectorScoreKindV1::IndexInspection
        {
            SourceReviewCoverageV2::RequestedIndexSections
        } else {
            SourceReviewCoverageV2::SuppliedCandidates
        };
        Ok(ReviewedSourceSearchV2 {
            review,
            coverage,
            quotes,
            content_groups,
        })
    }
}
