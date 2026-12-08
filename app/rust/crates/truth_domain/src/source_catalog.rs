//! One catalog for saved evidence regardless of acquisition mechanism.
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authored_source::{AuthoredSourceOriginV1, DeclaredMaterialPermissionV1};
use crate::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::operations::FactSourceV1;

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshotRefV1 {
    pub source_key: String,
    pub snapshot_ref: String,
}

impl SourceSnapshotRefV1 {
    pub fn valid(&self) -> bool {
        bounded(&self.source_key, 4096) && bounded(&self.snapshot_ref, 512)
    }

    pub fn fragment(&self, section_id: String) -> FactSourceV1 {
        FactSourceV1 {
            source_key: self.source_key.clone(),
            snapshot_ref: self.snapshot_ref.clone(),
            section_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceProvenanceV1 {
    Authored {
        origin: AuthoredSourceOriginV1,
        origin_reference: String,
        permission: DeclaredMaterialPermissionV1,
    },
    Captured {
        requested_url: String,
        final_url: String,
        redirect_chain: Vec<String>,
        content_type: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshotSummaryV1 {
    pub reference: SourceSnapshotRefV1,
    pub provenance: SourceProvenanceV1,
    /// Observation is declared for authored input, measured for capture.
    pub observed_at_utc_seconds: u64,
    pub recorded_at_utc_seconds: u64,
    /// Unknown until a publication date is independently supported.
    pub published_at_utc_seconds: Option<u64>,
    pub content_hash: String,
    pub section_count: usize,
    pub first_section: Option<FactSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCatalogSelectionV1 {
    ListSnapshots {
        source_key: Option<String>,
        after: Option<SourceSnapshotRefV1>,
        limit: u16,
    },
    ExactSection {
        reference: FactSourceV1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceCatalogReadV1 {
    pub scope: KnowledgeScopeV1,
    pub selection: SourceCatalogSelectionV1,
}

impl SourceCatalogReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let valid = match &self.selection {
            SourceCatalogSelectionV1::ListSnapshots {
                source_key,
                after,
                limit,
            } => {
                (1..=16).contains(limit)
                    && source_key.as_ref().is_none_or(|key| bounded(key, 4096))
                    && after.as_ref().is_none_or(|cursor| {
                        cursor.valid()
                            && source_key.as_ref().is_none_or(|key| key == &cursor.source_key)
                    })
            }
            SourceCatalogSelectionV1::ExactSection { reference } => {
                bounded(&reference.source_key, 4096)
                    && bounded(&reference.snapshot_ref, 512)
                    && bounded(&reference.section_id, 512)
            }
        };
        if !valid {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn page(
        &self,
        mut sources: Vec<SourceSnapshotSummaryV1>,
    ) -> Result<SourceCatalogReadResultV1, Failure> {
        let SourceCatalogSelectionV1::ListSnapshots { source_key, after, limit } = &self.selection
        else {
            return Err(Failure::InvalidInput);
        };
        let limit = usize::from(*limit);
        if limit == 0 || sources.len() > limit + 1 {
            return Err(Failure::ReceiptInvalid);
        }
        let mut previous = after.as_ref();
        for source in &sources {
            if !source.reference.valid()
                || source_key.as_ref().is_some_and(|key| key != &source.reference.source_key)
                || previous.is_some_and(|key| key >= &source.reference)
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(&source.reference);
        }
        let next_after = if sources.len() > limit {
            sources.truncate(limit);
            sources.last().map(|source| source.reference.clone())
        } else {
            None
        };
        Ok(SourceCatalogReadResultV1::Listed { sources, next_after })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCatalogReadResultV1 {
    SnapshotNotFound,
    Listed {
        sources: Vec<SourceSnapshotSummaryV1>,
        next_after: Option<SourceSnapshotRefV1>,
    },
    SectionNotFound {
        source: SourceSnapshotSummaryV1,
    },
    Found {
        source: SourceSnapshotSummaryV1,
        section: EvidenceSectionV1,
        section_content_hash: String,
        next_section: Option<FactSourceV1>,
    },
}

pub struct ReadSourceCatalog;

impl Operation for ReadSourceCatalog {
    type Input = SourceCatalogReadV1;
    type Output = SourceCatalogReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.sources.read",
            "postgres_store",
            &[("input", "evidence.source_catalog_read")],
            ("output", "evidence.source_catalog_read_result"),
            Some("postgres.evidence.sources.read"),
        )
    }
}
