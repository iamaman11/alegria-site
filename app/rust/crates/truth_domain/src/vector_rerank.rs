//! Independent V03 relevance ordering. Ranking is not a truth decision,
//! embedding computation, source read, or discovery of additional candidates.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::KnowledgeScopeV1;
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1;
use crate::operations::FactSourceV1;
use crate::source_catalog::{SourceCatalogReadResultV1, SourceObservationV1};
use crate::vector_sources::{assess_source_revision, SourceSearchFreshnessV1};

pub const MAX_RERANK_DOCUMENTS: usize = 32;
pub const MAX_RERANK_TEXT_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RerankModelV1 {
    #[serde(rename = "rerank-3")]
    Rerank3,
    #[serde(rename = "rerank-3-lite")]
    Rerank3Lite,
}

impl RerankModelV1 {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rerank3 => "rerank-3",
            Self::Rerank3Lite => "rerank-3-lite",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RerankDocumentV1 {
    pub key: String,
    pub text: String,
    /// Optional declared source lineage, not independent source attestation.
    pub source: Option<FactSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RerankRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub model: RerankModelV1,
    pub query: String,
    pub documents: Vec<RerankDocumentV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RankedDocumentV1 {
    pub key: String,
    pub text_hash: String,
    pub source: Option<FactSourceV1>,
    pub relevance_score: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RerankResultV1 {
    pub scope: KnowledgeScopeV1,
    pub model: RerankModelV1,
    pub query_hash: String,
    pub ranked: Vec<RankedDocumentV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RerankFailureV1 {
    InvalidScope,
    InvalidInput,
    BudgetExceeded,
    InvalidRanking,
    ProviderUnavailable,
    ReceiptInvalid,
}

impl operation_protocol::OwnerFailureSchema for RerankFailureV1 {
    const SCHEMA_ID: &'static str = "knowledge.rerank_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl std::fmt::Display for RerankFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for RerankFailureV1 {}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

impl RerankRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), RerankFailureV1> {
        use RerankFailureV1 as Failure;
        if !self.scope.valid_for(tenant) {
            return Err(Failure::InvalidScope);
        }
        let mut keys = BTreeSet::new();
        if self.query.trim().is_empty()
            || self.documents.is_empty()
            || self.documents.len() > MAX_RERANK_DOCUMENTS
            || self.documents.iter().any(|doc| {
                doc.key.is_empty()
                    || doc.key.len() > 128
                    || doc.key.trim() != doc.key
                    || doc.key.chars().any(char::is_control)
                    || !keys.insert(&doc.key)
                    || doc.text.trim().is_empty()
                    || doc
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.reference_valid())
            })
        {
            return Err(Failure::InvalidInput);
        }
        let bytes = self
            .documents
            .iter()
            .try_fold(self.query.len(), |sum, doc| sum.checked_add(doc.text.len()));
        if bytes.is_none_or(|bytes| bytes > MAX_RERANK_TEXT_BYTES) {
            return Err(Failure::BudgetExceeded);
        }
        Ok(())
    }

    /// The provider index is never exposed as business identity. The entire
    /// input set is retained, in score order, with stable input provenance.
    pub fn rank(
        &self,
        scores: &[(usize, f32)],
        tenant: &str,
    ) -> Result<RerankResultV1, RerankFailureV1> {
        use RerankFailureV1 as Failure;
        self.validate(tenant)?;
        let mut seen = BTreeSet::new();
        if scores.len() != self.documents.len()
            || scores.iter().any(|(index, score)| {
                *index >= self.documents.len()
                    || !seen.insert(*index)
                    || !(0.0..=1.0).contains(score)
            })
            || scores.windows(2).any(|pair| pair[0].1 < pair[1].1)
        {
            return Err(Failure::InvalidRanking);
        }
        let mut ranked = scores
            .iter()
            .map(|(index, score)| {
                let doc = &self.documents[*index];
                RankedDocumentV1 {
                    key: doc.key.clone(),
                    text_hash: hash(&doc.text),
                    source: doc.source.clone(),
                    relevance_score: *score,
                }
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|left, right| {
            right
                .relevance_score
                .total_cmp(&left.relevance_score)
                .then_with(|| left.key.cmp(&right.key))
        });
        let result = RerankResultV1 {
            scope: self.scope.clone(),
            model: self.model,
            query_hash: hash(&self.query),
            ranked,
        };
        result.validate_for(self, tenant)?;
        Ok(result)
    }
}

impl RerankResultV1 {
    pub fn validate_for(
        &self,
        request: &RerankRequestV1,
        tenant: &str,
    ) -> Result<(), RerankFailureV1> {
        use RerankFailureV1 as Failure;
        request.validate(tenant)?;
        let mut expected: BTreeMap<_, _> = request
            .documents
            .iter()
            .map(|doc| (doc.key.as_str(), doc))
            .collect();
        if self.scope != request.scope
            || self.model != request.model
            || self.query_hash != hash(&request.query)
            || self.ranked.len() != request.documents.len()
        {
            return Err(Failure::ReceiptInvalid);
        }
        for item in &self.ranked {
            let doc = expected
                .remove(item.key.as_str())
                .ok_or(Failure::ReceiptInvalid)?;
            if item.text_hash != hash(&doc.text)
                || item.source != doc.source
                || !(0.0..=1.0).contains(&item.relevance_score)
            {
                return Err(Failure::ReceiptInvalid);
            }
        }
        if !expected.is_empty()
            || self.ranked.windows(2).any(|pair| {
                pair[0].relevance_score < pair[1].relevance_score
                    || (pair[0].relevance_score == pair[1].relevance_score
                        && pair[0].key > pair[1].key)
            })
        {
            return Err(Failure::InvalidRanking);
        }
        Ok(())
    }
}

/// A current policy is required by default for research about the present.
/// Historical/unassessed materials are only used by explicit selection.
/// Withdrawn and future observations are never eligible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RerankSourceFreshnessV1 {
    CurrentOnly,
    IncludeHistorical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareSourceRerankV1 {
    pub scope: KnowledgeScopeV1,
    pub model: RerankModelV1,
    pub query: String,
    pub sections: Vec<FactSourceV1>,
    pub freshness: RerankSourceFreshnessV1,
}

impl PrepareSourceRerankV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let mut seen = BTreeSet::new();
        if self.query.trim().is_empty()
            || self.query.len() > MAX_RERANK_TEXT_BYTES
            || self.sections.is_empty()
            || self.sections.len() > MAX_RERANK_DOCUMENTS
            || self.sections.iter().any(|source| {
                !source.reference_valid()
                    || !seen.insert((&source.source_key, &source.snapshot_ref, &source.section_id))
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    /// The caller selects exact saved sections. Only the PostgreSQL owner
    /// provides their bytes, actual identity and policy assessment.
    pub fn prepare(
        &self,
        reads: Vec<(SourceCatalogReadResultV1, Vec<SourceObservationV1>)>,
        assessed_at: u64,
        tenant: &str,
    ) -> Result<RerankRequestV1, KnowledgeSchemaFailureV1> {
        use KnowledgeSchemaFailureV1 as Failure;
        self.validate(tenant)?;
        if assessed_at == 0 || reads.len() != self.sections.len() {
            return Err(Failure::ReceiptInvalid);
        }
        let mut documents = Vec::with_capacity(reads.len());
        for (reference, (read, newest)) in self.sections.iter().zip(reads) {
            let SourceCatalogReadResultV1::Found {
                source,
                section,
                section_content_hash,
                ..
            } = read
            else {
                return Err(Failure::ReceiptInvalid);
            };
            if section.scope != self.scope
                || &section.source != reference
                || source.reference.source_key != reference.source_key
                || source.reference.snapshot_ref != reference.snapshot_ref
                || section_content_hash != hash(&section.text)
            {
                return Err(Failure::ReceiptInvalid);
            }
            let freshness = match self.freshness {
                RerankSourceFreshnessV1::CurrentOnly => SourceSearchFreshnessV1::CurrentLatest,
                RerankSourceFreshnessV1::IncludeHistorical => {
                    SourceSearchFreshnessV1::IncludeHistorical
                }
            };
            if assess_source_revision(&source, reference, &newest, assessed_at, freshness, None)?
                .is_some()
            {
                return Err(Failure::AdmissionDenied);
            }
            let mut identity = blake3::Hasher::new();
            for part in [
                &reference.source_key,
                &reference.snapshot_ref,
                &reference.section_id,
            ] {
                identity.update(&(part.len() as u64).to_le_bytes());
                identity.update(part.as_bytes());
            }
            documents.push(RerankDocumentV1 {
                key: identity.finalize().to_hex().to_string(),
                text: section.text,
                source: Some(section.source),
            });
        }
        let request = RerankRequestV1 {
            scope: self.scope.clone(),
            model: self.model,
            query: self.query.clone(),
            documents,
        };
        request.validate(tenant).map_err(|error| match error {
            RerankFailureV1::BudgetExceeded => Failure::ResultTooLarge,
            _ => Failure::InvalidInput,
        })?;
        Ok(request)
    }
}

/// Independently prepare a ranking input from saved evidence without a paid
/// call. Temporal composes this output with the existing rerank operation.
pub struct PrepareSourceRerank;

impl Operation for PrepareSourceRerank {
    type Input = PrepareSourceRerankV1;
    type Output = RerankRequestV1;
    type Failure = KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.sources.prepare_rerank",
            "postgres_store",
            &[("input", "evidence.source_rerank_preparation")],
            ("output", "knowledge.rerank_request"),
            Some("postgres.evidence.sources.prepare_rerank"),
        )
    }
}

/// Paid independent effect. Runtime registration requires the native owner,
/// installed tariff, durable receipt and History proof.
pub struct RerankDocuments;

impl Operation for RerankDocuments {
    type Input = RerankRequestV1;
    type Output = RerankResultV1;
    type Failure = RerankFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.rerank",
            "knowledge_vector",
            &[("input", "knowledge.rerank_request")],
            ("output", "knowledge.rerank_result"),
            Some("knowledge.rerank"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> RerankRequestV1 {
        RerankRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "chairs".into(),
            },
            model: RerankModelV1::Rerank3,
            query: "Гарантия на кресло".into(),
            documents: ["z", "a", "m"]
                .into_iter()
                .map(|key| RerankDocumentV1 {
                    key: key.into(),
                    text: format!("Document {key}"),
                    source: None,
                })
                .collect(),
        }
    }

    #[test]
    fn ranking_preserves_every_identity_and_stable_ties() {
        let request = request();
        let result = request
            .rank(&[(0, 0.9), (1, 0.9), (2, 0.1)], "tenant")
            .unwrap();
        assert_eq!(
            result
                .ranked
                .iter()
                .map(|doc| doc.key.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "z", "m"]
        );
        let mut changed = result.clone();
        changed.ranked[0].text_hash = "bad".into();
        assert!(changed.validate_for(&request, "tenant").is_err());
        assert!(result.validate_for(&request, "foreign").is_err());
    }

    #[test]
    fn source_preparation_rejects_duplicate_and_unresolved_sections() {
        let request = request();
        let source = FactSourceV1 {
            source_key: "authored:one".into(),
            snapshot_ref: "revision-one".into(),
            section_id: "0".into(),
        };
        let mut preparation = PrepareSourceRerankV1 {
            scope: request.scope,
            model: request.model,
            query: request.query,
            sections: vec![source.clone()],
            freshness: RerankSourceFreshnessV1::CurrentOnly,
        };
        assert!(preparation.validate("tenant").is_ok());
        assert!(preparation.validate("foreign").is_err());
        assert!(preparation.prepare(Vec::new(), 100, "tenant").is_err());
        assert!(preparation
            .prepare(
                vec![(SourceCatalogReadResultV1::SnapshotNotFound, Vec::new())],
                100,
                "tenant",
            )
            .is_err());
        preparation.sections.push(source);
        assert!(preparation.validate("tenant").is_err());
    }

    #[test]
    fn policy_freshness_is_explicit_and_never_admits_withdrawn_or_future_material() {
        use crate::authored_source::{AuthoredSourceOriginV1, DeclaredMaterialPermissionV1};
        use crate::knowledge_model::EvidenceSectionV1;
        use crate::source_catalog::{
            SourceFreshnessV1, SourcePolicyAssessmentV1, SourceProvenanceV1, SourceSnapshotRefV1,
            SourceSnapshotSummaryV1,
        };

        let request = request();
        let reference = FactSourceV1 {
            source_key: "authored:one".into(),
            snapshot_ref: "revision-one".into(),
            section_id: "0".into(),
        };
        let text = "Exact warranty statement".to_owned();
        let mut preparation = PrepareSourceRerankV1 {
            scope: request.scope,
            model: request.model,
            query: request.query,
            sections: vec![reference.clone()],
            freshness: RerankSourceFreshnessV1::CurrentOnly,
        };
        let reads = |freshness, observed| {
            vec![(
                SourceCatalogReadResultV1::Found {
                    source: SourceSnapshotSummaryV1 {
                        reference: SourceSnapshotRefV1 {
                            source_key: reference.source_key.clone(),
                            snapshot_ref: reference.snapshot_ref.clone(),
                        },
                        provenance: SourceProvenanceV1::Authored {
                            origin: AuthoredSourceOriginV1::SuppliedDocument,
                            origin_reference: "manual".into(),
                            permission: DeclaredMaterialPermissionV1::InternalResearch,
                        },
                        assessment: SourcePolicyAssessmentV1 {
                            policy: None,
                            assessed_at_utc_seconds: 100,
                            freshness,
                        },
                        observed_at_utc_seconds: observed,
                        latest_observed_at_utc_seconds: observed,
                        observation_count: 1,
                        recorded_at_utc_seconds: 100,
                        published_at_utc_seconds: None,
                        content_hash: hash(&text),
                        section_count: 1,
                        first_section: Some(reference.clone()),
                    },
                    section: EvidenceSectionV1 {
                        scope: preparation.scope.clone(),
                        source: reference.clone(),
                        text: text.clone(),
                    },
                    section_content_hash: hash(&text),
                    next_section: None,
                },
                vec![SourceObservationV1 {
                    reference: SourceSnapshotRefV1 {
                        source_key: reference.source_key.clone(),
                        snapshot_ref: reference.snapshot_ref.clone(),
                    },
                    observed_at_utc_seconds: observed,
                    recorded_at_utc_seconds: 100,
                }],
            )]
        };
        let current = SourceFreshnessV1::Current {
            valid_until_utc_seconds: 120,
        };
        let stale = SourceFreshnessV1::Stale {
            valid_until_utc_seconds: 90,
        };
        assert!(preparation
            .prepare(reads(current, 50), 100, "tenant")
            .is_ok());
        assert!(preparation
            .prepare(reads(stale, 50), 100, "tenant")
            .is_err());
        assert!(preparation
            .prepare(reads(SourceFreshnessV1::PolicyUnknown, 50), 100, "tenant")
            .is_err());
        let mut superseded = reads(current, 50);
        let mut newer = superseded[0].1[0].clone();
        newer.reference.snapshot_ref = "revision-two".into();
        newer.observed_at_utc_seconds = 60;
        superseded[0].1.insert(0, newer);
        assert!(preparation
            .prepare(superseded.clone(), 100, "tenant")
            .is_err());
        let mut tied = superseded.clone();
        tied[0].1[0].observed_at_utc_seconds = 50;
        assert!(preparation.prepare(tied, 100, "tenant").is_err());
        preparation.freshness = RerankSourceFreshnessV1::IncludeHistorical;
        assert!(preparation.prepare(superseded, 100, "tenant").is_ok());
        let prepared = preparation
            .prepare(reads(stale, 50), 100, "tenant")
            .unwrap();
        assert_eq!(prepared.documents[0].source.as_ref(), Some(&reference));
        assert_eq!(prepared.documents[0].text, text);
        assert!(preparation
            .prepare(reads(SourceFreshnessV1::PolicyUnknown, 50), 100, "tenant")
            .is_ok());
        assert!(preparation
            .prepare(reads(SourceFreshnessV1::Withdrawn, 50), 100, "tenant")
            .is_err());
        assert!(preparation
            .prepare(reads(SourceFreshnessV1::PolicyUnknown, 101), 100, "tenant")
            .is_err());
    }

    #[test]
    fn malformed_rankings_and_inputs_fail_closed() {
        let mut request = request();
        for scores in [
            vec![(0, 0.9), (0, 0.8), (2, 0.1)],
            vec![(0, 0.9), (1, 0.8), (3, 0.1)],
            vec![(0, 0.9), (1, 0.8)],
            vec![(0, f32::NAN), (1, 0.8), (2, 0.1)],
            vec![(0, 0.1), (1, 0.9), (2, 0.1)],
        ] {
            assert!(request.rank(&scores, "tenant").is_err());
        }
        request.documents[1].key = request.documents[0].key.clone();
        assert!(request.validate("tenant").is_err());
    }
}
