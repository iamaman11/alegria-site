//! One catalog for saved evidence regardless of acquisition mechanism.
use operation_protocol::{
    enforce_json_budget, JsonBudgetError, Operation, OperationContract, DAG_MAX_RESULT_BYTES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authored_source::{AuthoredSourceOriginV1, DeclaredMaterialPermissionV1};
use crate::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::operations::{
    source_identity_component_valid, source_key_valid, FactSourceV1, MAX_SOURCE_FRAGMENT_KEY_BYTES,
};
use crate::source_policy::{PolicySourceV1, RecordedSourcePolicyV1, SourcePolicyStatusV1};

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

const MAX_CATALOG_ROWS: u16 = 16;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshotRefV1 {
    pub source_key: String,
    pub snapshot_ref: String,
}

impl SourceSnapshotRefV1 {
    pub fn valid(&self) -> bool {
        source_key_valid(&self.source_key)
            && source_identity_component_valid(&self.snapshot_ref, MAX_SOURCE_FRAGMENT_KEY_BYTES)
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

/// Policy-based freshness is not a truth verdict or a publication date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceFreshnessV1 {
    PolicyUnknown,
    Withdrawn,
    ObservationInFuture,
    Current { valid_until_utc_seconds: u64 },
    Stale { valid_until_utc_seconds: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicyAssessmentV1 {
    pub policy: Option<RecordedSourcePolicyV1>,
    pub assessed_at_utc_seconds: u64,
    pub freshness: SourceFreshnessV1,
}

impl SourcePolicyAssessmentV1 {
    pub fn assess(
        scope: &KnowledgeScopeV1,
        reference: &SourceSnapshotRefV1,
        latest_observed: u64,
        assessed_at: u64,
        policy: Option<RecordedSourcePolicyV1>,
    ) -> Result<Self, Failure> {
        if assessed_at == 0 || latest_observed == 0 {
            return Err(Failure::ReceiptInvalid);
        }
        let freshness = if let Some(record) = &policy {
            let expected = match reference.source_key.strip_prefix("authored:") {
                Some(key) => PolicySourceV1::Authored { key: key.into() },
                None => PolicySourceV1::Captured {
                    key: reference.source_key.clone(),
                },
            };
            record.validate(&scope.tenant_id)?;
            if &record.policy.scope != scope || record.policy.source != expected {
                return Err(Failure::ReceiptInvalid);
            }
            if record.policy.status == SourcePolicyStatusV1::Withdrawn {
                SourceFreshnessV1::Withdrawn
            } else if latest_observed > assessed_at {
                SourceFreshnessV1::ObservationInFuture
            } else {
                let valid_until_utc_seconds = latest_observed
                    .checked_add(u64::from(record.policy.freshness_ttl_days) * 86_400)
                    .ok_or(Failure::ReceiptInvalid)?;
                if assessed_at < valid_until_utc_seconds {
                    SourceFreshnessV1::Current {
                        valid_until_utc_seconds,
                    }
                } else {
                    SourceFreshnessV1::Stale {
                        valid_until_utc_seconds,
                    }
                }
            }
        } else {
            SourceFreshnessV1::PolicyUnknown
        };
        Ok(Self {
            policy,
            assessed_at_utc_seconds: assessed_at,
            freshness,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshotSummaryV1 {
    pub reference: SourceSnapshotRefV1,
    pub provenance: SourceProvenanceV1,
    pub assessment: SourcePolicyAssessmentV1,
    /// Observation is declared for authored input, measured for capture.
    pub observed_at_utc_seconds: u64,
    /// Latest known observation of this exact snapshot, not publication time.
    pub latest_observed_at_utc_seconds: u64,
    pub observation_count: u64,
    pub recorded_at_utc_seconds: u64,
    /// Unknown until a publication date is independently supported.
    pub published_at_utc_seconds: Option<u64>,
    pub content_hash: String,
    pub section_count: usize,
    pub first_section: Option<FactSourceV1>,
}

/// Exact section and content identity obtained from the source catalog.
/// Immutable reference and digest, not a freshness or truth claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExpectedSourceSectionV1 {
    pub source: FactSourceV1,
    pub text_hash: String,
}

/// Filter by declared origin, observation time and literal text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceCatalogOriginV1 {
    Captured,
    AuthorStatement,
    CustomerQuestion,
    SuppliedDocument,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceCatalogFilterV1 {
    pub query: Option<String>,
    pub origin: Option<SourceCatalogOriginV1>,
    pub observed_from_utc_seconds: Option<u64>,
    pub observed_to_utc_seconds: Option<u64>,
}

impl SourceCatalogFilterV1 {
    fn valid(&self) -> bool {
        self.query.as_ref().is_none_or(|query| bounded(query, 256))
            && [self.observed_from_utc_seconds, self.observed_to_utc_seconds]
                .into_iter()
                .flatten()
                .all(|time| time > 0 && time <= i64::MAX as u64)
            && self
                .observed_from_utc_seconds
                .zip(self.observed_to_utc_seconds)
                .is_none_or(|(from, to)| from <= to)
    }

    fn matches_metadata(&self, source: &SourceSnapshotSummaryV1) -> bool {
        let origin = match &source.provenance {
            SourceProvenanceV1::Captured { .. } => SourceCatalogOriginV1::Captured,
            SourceProvenanceV1::Authored { origin, .. } => match origin {
                AuthoredSourceOriginV1::AuthorStatement => SourceCatalogOriginV1::AuthorStatement,
                AuthoredSourceOriginV1::CustomerQuestion => SourceCatalogOriginV1::CustomerQuestion,
                AuthoredSourceOriginV1::SuppliedDocument => SourceCatalogOriginV1::SuppliedDocument,
            },
        };
        self.origin.is_none_or(|expected| expected == origin)
            && self
                .observed_from_utc_seconds
                .is_none_or(|from| source.observed_at_utc_seconds >= from)
            && self
                .observed_to_utc_seconds
                .is_none_or(|to| source.observed_at_utc_seconds <= to)
    }
}

/// Chronological observation cursor, stable for equal observation times.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceObservationCursorV1 {
    pub observed_at_utc_seconds: u64,
    pub snapshot_ref: String,
}

impl SourceObservationCursorV1 {
    fn valid(&self) -> bool {
        (1..=i64::MAX as u64).contains(&self.observed_at_utc_seconds)
            && source_identity_component_valid(&self.snapshot_ref, MAX_SOURCE_FRAGMENT_KEY_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceObservationV1 {
    pub reference: SourceSnapshotRefV1,
    pub observed_at_utc_seconds: u64,
    pub recorded_at_utc_seconds: u64,
}

impl SourceObservationV1 {
    fn cursor(&self) -> SourceObservationCursorV1 {
        SourceObservationCursorV1 {
            observed_at_utc_seconds: self.observed_at_utc_seconds,
            snapshot_ref: self.reference.snapshot_ref.clone(),
        }
    }
}

/// A continuation across immutable snapshots and their document-order sections.
/// The scope is checked on every read; this is not a global snapshot token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCorpusCursorV1 {
    AfterSnapshot {
        snapshot: SourceSnapshotRefV1,
    },
    WithinSnapshot {
        snapshot: SourceSnapshotRefV1,
        offset: u32,
    },
}

impl SourceCorpusCursorV1 {
    fn valid(&self) -> bool {
        match self {
            Self::AfterSnapshot { snapshot } => snapshot.valid(),
            Self::WithinSnapshot { snapshot, offset } => {
                snapshot.valid() && *offset > 0 && *offset <= i32::MAX as u32
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCatalogSelectionV1 {
    ListSnapshots {
        source_key: Option<String>,
        filter: Option<SourceCatalogFilterV1>,
        after: Option<SourceSnapshotRefV1>,
        #[schemars(range(min = 1, max = MAX_CATALOG_ROWS))]
        limit: u16,
    },
    ExactSection {
        reference: FactSourceV1,
    },
    /// Enumerate exact immutable sections in their saved document order.
    ListSections {
        snapshot: SourceSnapshotRefV1,
        offset: u32,
        #[schemars(range(min = 1, max = MAX_CATALOG_ROWS))]
        limit: u16,
    },
    /// Walk every registered snapshot, without a separate snapshot-list read.
    ListCorpusSections {
        after: Option<SourceCorpusCursorV1>,
        #[schemars(range(min = 1, max = MAX_CATALOG_ROWS))]
        limit: u16,
    },
    ListObservations {
        source_key: String,
        after: Option<SourceObservationCursorV1>,
        #[schemars(range(min = 1, max = MAX_CATALOG_ROWS))]
        limit: u16,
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
                filter,
                after,
                limit,
            } => {
                (1..=MAX_CATALOG_ROWS).contains(limit)
                    && filter.as_ref().is_none_or(SourceCatalogFilterV1::valid)
                    && source_key.as_deref().is_none_or(source_key_valid)
                    && after.as_ref().is_none_or(|cursor| {
                        cursor.valid()
                            && source_key
                                .as_ref()
                                .is_none_or(|key| key == &cursor.source_key)
                    })
            }
            SourceCatalogSelectionV1::ExactSection { reference } => reference.reference_valid(),
            SourceCatalogSelectionV1::ListSections {
                snapshot,
                offset,
                limit,
            } => {
                snapshot.valid()
                    && *offset <= i32::MAX as u32
                    && (1..=MAX_CATALOG_ROWS).contains(limit)
            }
            SourceCatalogSelectionV1::ListCorpusSections { after, limit } => {
                (1..=MAX_CATALOG_ROWS).contains(limit)
                    && after.as_ref().is_none_or(SourceCorpusCursorV1::valid)
            }
            SourceCatalogSelectionV1::ListObservations {
                source_key,
                after,
                limit,
            } => {
                source_key_valid(source_key)
                    && (1..=MAX_CATALOG_ROWS).contains(limit)
                    && after.as_ref().is_none_or(SourceObservationCursorV1::valid)
            }
        };
        if !valid {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn observation_page(
        &self,
        mut observations: Vec<SourceObservationV1>,
    ) -> Result<SourceCatalogReadResultV1, Failure> {
        let SourceCatalogSelectionV1::ListObservations {
            source_key,
            after,
            limit,
        } = &self.selection
        else {
            return Err(Failure::InvalidInput);
        };
        let limit = usize::from(*limit);
        if limit == 0 || observations.len() > limit + 1 {
            return Err(Failure::ReceiptInvalid);
        }
        let mut previous = after.clone();
        for observation in &observations {
            let cursor = observation.cursor();
            if !cursor.valid()
                || !observation.reference.valid()
                || &observation.reference.source_key != source_key
                || observation.recorded_at_utc_seconds == 0
                || previous.as_ref().is_some_and(|key| key >= &cursor)
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(cursor);
        }
        let total = observations.len();
        observations.truncate(limit);
        loop {
            let next_after = if observations.len() < total {
                observations.last().map(SourceObservationV1::cursor)
            } else {
                None
            };
            let result = SourceCatalogReadResultV1::Observations {
                observations,
                next_after,
            };
            match enforce_json_budget(&result, DAG_MAX_RESULT_BYTES / 4, "source observations") {
                Ok(()) => return Ok(result),
                Err(JsonBudgetError::EnvelopeSerialization(_)) => return Err(Failure::WireInvalid),
                Err(JsonBudgetError::ResourceBudgetExceeded { .. }) => {
                    let SourceCatalogReadResultV1::Observations {
                        observations: mut oversized,
                        ..
                    } = result
                    else {
                        return Err(Failure::ReceiptInvalid);
                    };
                    if oversized.len() <= 1 {
                        return Err(Failure::ResultTooLarge);
                    }
                    oversized.pop();
                    observations = oversized;
                }
            }
        }
    }

    pub fn page(
        &self,
        mut sources: Vec<SourceSnapshotSummaryV1>,
    ) -> Result<SourceCatalogReadResultV1, Failure> {
        let SourceCatalogSelectionV1::ListSnapshots {
            source_key,
            filter,
            after,
            limit,
        } = &self.selection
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
                || filter
                    .as_ref()
                    .is_some_and(|filter| !filter.matches_metadata(source))
                || source_key
                    .as_ref()
                    .is_some_and(|key| key != &source.reference.source_key)
                || previous.is_some_and(|key| key >= &source.reference)
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(&source.reference);
        }
        let total = sources.len();
        sources.truncate(limit);
        loop {
            let next_after = if sources.len() < total {
                sources.last().map(|source| source.reference.clone())
            } else {
                None
            };
            let result = SourceCatalogReadResultV1::Listed {
                sources,
                next_after,
            };
            // Leave room for the native byte-array envelope and receipt.
            match enforce_json_budget(&result, DAG_MAX_RESULT_BYTES / 4, "source catalog page") {
                Ok(()) => return Ok(result),
                Err(JsonBudgetError::EnvelopeSerialization(_)) => return Err(Failure::WireInvalid),
                Err(JsonBudgetError::ResourceBudgetExceeded { .. }) => {
                    let SourceCatalogReadResultV1::Listed {
                        sources: mut oversized,
                        ..
                    } = result
                    else {
                        return Err(Failure::ReceiptInvalid);
                    };
                    if oversized.len() <= 1 {
                        return Err(Failure::ResultTooLarge);
                    }
                    oversized.pop();
                    sources = oversized;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceCatalogReadResultV1 {
    SnapshotNotFound,
    Observations {
        observations: Vec<SourceObservationV1>,
        next_after: Option<SourceObservationCursorV1>,
    },
    Listed {
        sources: Vec<SourceSnapshotSummaryV1>,
        next_after: Option<SourceSnapshotRefV1>,
    },
    SectionNotFound {
        source: SourceSnapshotSummaryV1,
    },
    Sections {
        source: SourceSnapshotSummaryV1,
        sections: Vec<ExpectedSourceSectionV1>,
        next_offset: Option<u32>,
    },
    CorpusSections {
        scope: KnowledgeScopeV1,
        source: SourceSnapshotSummaryV1,
        sections: Vec<ExpectedSourceSectionV1>,
        next_after: SourceCorpusCursorV1,
    },
    CorpusEnd {
        scope: KnowledgeScopeV1,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(key: &str) -> SourceSnapshotSummaryV1 {
        let reference = SourceSnapshotRefV1 {
            source_key: key.into(),
            snapshot_ref: "first".into(),
        };
        SourceSnapshotSummaryV1 {
            first_section: Some(reference.fragment("0".into())),
            reference,
            provenance: SourceProvenanceV1::Authored {
                origin: AuthoredSourceOriginV1::CustomerQuestion,
                origin_reference: "customer interview".into(),
                permission: DeclaredMaterialPermissionV1::InternalResearch,
            },
            assessment: SourcePolicyAssessmentV1 {
                policy: None,
                assessed_at_utc_seconds: 456,
                freshness: SourceFreshnessV1::PolicyUnknown,
            },
            observed_at_utc_seconds: 123,
            latest_observed_at_utc_seconds: 123,
            observation_count: 1,
            recorded_at_utc_seconds: 456,
            published_at_utc_seconds: None,
            content_hash: "a".repeat(64),
            section_count: 1,
        }
    }

    #[test]
    fn freshness_uses_explicit_policy_and_latest_observation() {
        use crate::operations::{FactAuthorityClassV1, FactSourcePolicyV1};
        use crate::source_policy::SourcePolicyV1;
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "furniture".into(),
        };
        let reference = summary("authored:a").reference;
        let mut record = RecordedSourcePolicyV1 {
            policy: SourcePolicyV1 {
                scope: scope.clone(),
                source: PolicySourceV1::Authored { key: "a".into() },
                revision: 1,
                status: SourcePolicyStatusV1::Enabled,
                authority: FactSourcePolicyV1 {
                    authority_class: FactAuthorityClassV1::Unknown,
                    trust_level: 0,
                    independence_group_key: Some("a".into()),
                },
                freshness_ttl_days: 1,
                reason: "Daily review".into(),
            },
            recorded_by: "expert".into(),
            recorded_at_utc_seconds: 100,
        };
        let assess = |at, record| {
            SourcePolicyAssessmentV1::assess(&scope, &reference, 123, at, record)
                .map(|assessment| assessment.freshness)
        };
        assert_eq!(assess(456, None), Ok(SourceFreshnessV1::PolicyUnknown));
        assert_eq!(
            assess(456, Some(record.clone())),
            Ok(SourceFreshnessV1::Current {
                valid_until_utc_seconds: 86_523
            })
        );
        assert_eq!(
            assess(86_523, Some(record.clone())),
            Ok(SourceFreshnessV1::Stale {
                valid_until_utc_seconds: 86_523
            })
        );
        assert_eq!(
            assess(122, Some(record.clone())),
            Ok(SourceFreshnessV1::ObservationInFuture)
        );
        record.policy.status = SourcePolicyStatusV1::Withdrawn;
        assert_eq!(
            assess(456, Some(record.clone())),
            Ok(SourceFreshnessV1::Withdrawn)
        );
        record.policy.source = PolicySourceV1::Authored { key: "b".into() };
        assert_eq!(assess(456, Some(record)), Err(Failure::ReceiptInvalid));
    }

    #[test]
    fn filter_validates_bounds_and_rejects_mismatched_metadata() {
        let first = summary("authored:a");
        let mut filter = SourceCatalogFilterV1 {
            query: Some("wood".into()),
            origin: Some(SourceCatalogOriginV1::CustomerQuestion),
            observed_from_utc_seconds: Some(123),
            observed_to_utc_seconds: Some(123),
        };
        assert!(filter.valid());
        assert!(filter.matches_metadata(&first));
        filter.observed_from_utc_seconds = Some(124);
        assert!(!filter.valid());
        assert!(!filter.matches_metadata(&first));
        filter.observed_from_utc_seconds = None;
        filter.origin = Some(SourceCatalogOriginV1::Captured);
        assert!(!filter.matches_metadata(&first));
        filter.query = Some(" ".into());
        assert!(!filter.valid());
    }

    #[test]
    fn catalog_pages_preserve_exact_snapshot_identity() {
        let first = summary("authored:a");
        let second = summary("authored:b");
        let request = SourceCatalogReadV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            selection: SourceCatalogSelectionV1::ListSnapshots {
                source_key: None,
                filter: None,
                after: None,
                limit: 1,
            },
        };
        assert_eq!(request.validate("foreign"), Err(Failure::AdmissionDenied));
        assert_eq!(
            request.page(vec![first.clone(), second.clone()]),
            Ok(SourceCatalogReadResultV1::Listed {
                sources: vec![first.clone()],
                next_after: Some(first.reference.clone()),
            })
        );
        assert_eq!(
            request.page(vec![second, first]),
            Err(Failure::ReceiptInvalid)
        );
    }
}
