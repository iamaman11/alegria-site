//! Authored materials are immutable observations, never verified facts.
//! The existing PostgreSQL owner authenticates scope and persists exact bytes.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{key_valid, EvidenceSectionV1, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::operations::FactSourceV1;

const MAX_TEXT_BYTES: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthoredSourceOriginV1 {
    AuthorStatement,
    CustomerQuestion,
    SuppliedDocument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeclaredMaterialPermissionV1 {
    InternalResearch,
    ReproductionPermitted,
}

/// Stable source and snapshot keys are supplied by the author. A different
/// observation needs a new snapshot key; identical re-import is safe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceImportV1 {
    pub scope: KnowledgeScopeV1,
    pub source_key: String,
    pub snapshot_key: String,
    pub origin: AuthoredSourceOriginV1,
    pub origin_reference: String,
    pub permission: DeclaredMaterialPermissionV1,
    pub observed_at_utc_seconds: u64,
    pub text: String,
}

fn bounded_reference(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

impl AuthoredSourceImportV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.source_key)
            || !key_valid(&self.snapshot_key)
            || !bounded_reference(&self.origin_reference)
            || self.observed_at_utc_seconds == 0
            || self.observed_at_utc_seconds > i64::MAX as u64
            || self.text.trim().is_empty()
            || self.text.len() > MAX_TEXT_BYTES
            || self.text.contains('\0')
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn summary(&self) -> AuthoredSourceSummaryV1 {
        AuthoredSourceSummaryV1 {
            scope: self.scope.clone(),
            source_key: self.source_key.clone(),
            snapshot_key: self.snapshot_key.clone(),
            origin: self.origin,
            origin_reference: self.origin_reference.clone(),
            permission: self.permission,
            observed_at_utc_seconds: self.observed_at_utc_seconds,
            content_hash: blake3::hash(self.text.as_bytes()).to_hex().to_string(),
            section_count: source_section_contracts::raw_section_chunks(&self.text).count(),
        }
    }

    pub fn section(&self, order: usize) -> Option<EvidenceSectionV1> {
        let text = source_section_contracts::raw_section_chunks(&self.text).nth(order)?;
        Some(EvidenceSectionV1 {
            scope: self.scope.clone(),
            source: FactSourceV1 {
                source_key: format!("authored:{}", self.source_key),
                snapshot_ref: self.snapshot_key.clone(),
                section_id: order.to_string(),
            },
            text: text.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceSummaryV1 {
    pub scope: KnowledgeScopeV1,
    pub source_key: String,
    pub snapshot_key: String,
    pub origin: AuthoredSourceOriginV1,
    pub origin_reference: String,
    pub permission: DeclaredMaterialPermissionV1,
    pub observed_at_utc_seconds: u64,
    pub content_hash: String,
    pub section_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceReceiptV1 {
    pub source: AuthoredSourceSummaryV1,
    pub dispatch_key: String,
}

/// Stable ascending keyset cursor. It is not a frozen database snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceCursorV1 {
    pub source_key: String,
    pub snapshot_key: String,
}

impl AuthoredSourceCursorV1 {
    fn valid(&self) -> bool {
        key_valid(&self.source_key) && key_valid(&self.snapshot_key)
    }

    fn from_material(material: &AuthoredSourceImportV1) -> Self {
        Self {
            source_key: material.source_key.clone(),
            snapshot_key: material.snapshot_key.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuthoredSourceSelectionV1 {
    ExactSection {
        source_key: String,
        snapshot_key: String,
        section_order: usize,
    },
    ListSnapshots {
        source_key: Option<String>,
        after: Option<AuthoredSourceCursorV1>,
        limit: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceReadV1 {
    pub scope: KnowledgeScopeV1,
    pub selection: AuthoredSourceSelectionV1,
}

impl AuthoredSourceReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let valid = match &self.selection {
            AuthoredSourceSelectionV1::ExactSection {
                source_key,
                snapshot_key,
                ..
            } => key_valid(source_key) && key_valid(snapshot_key),
            AuthoredSourceSelectionV1::ListSnapshots {
                source_key,
                after,
                limit,
            } => {
                (1..=16).contains(limit)
                    && source_key.as_ref().is_none_or(|key| key_valid(key))
                    && after.as_ref().is_none_or(|cursor| {
                        cursor.valid()
                            && source_key
                                .as_ref()
                                .is_none_or(|key| key == &cursor.source_key)
                    })
            }
        };
        if !valid {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    /// Reject mismatched scope, ordering and cursor before returning results.
    /// The owner supplies up to limit+1 rows, not an unbounded collection.
    pub fn read_result(
        &self,
        materials: Vec<AuthoredSourceImportV1>,
        tenant: &str,
    ) -> Result<AuthoredSourceReadResultV1, Failure> {
        self.validate(tenant)?;
        for material in &materials {
            if material.scope != self.scope || material.validate(tenant).is_err() {
                return Err(Failure::ReceiptInvalid);
            }
        }
        match &self.selection {
            AuthoredSourceSelectionV1::ExactSection {
                source_key,
                snapshot_key,
                section_order,
            } => {
                if materials.len() > 1 {
                    return Err(Failure::ReceiptInvalid);
                }
                let Some(material) = materials.into_iter().next() else {
                    return Ok(AuthoredSourceReadResultV1::SnapshotNotFound);
                };
                if &material.source_key != source_key || &material.snapshot_key != snapshot_key {
                    return Err(Failure::ReceiptInvalid);
                }
                let source = material.summary();
                Ok(match material.section(*section_order) {
                    Some(section) => AuthoredSourceReadResultV1::Found { source, section },
                    None => AuthoredSourceReadResultV1::SectionNotFound { source },
                })
            }
            AuthoredSourceSelectionV1::ListSnapshots {
                source_key,
                after,
                limit,
            } => {
                let limit = usize::from(*limit);
                if materials.len() > limit + 1 {
                    return Err(Failure::ReceiptInvalid);
                }
                let mut previous = after.clone();
                for material in &materials {
                    let cursor = AuthoredSourceCursorV1::from_material(material);
                    if source_key
                        .as_ref()
                        .is_some_and(|key| key != &cursor.source_key)
                        || previous.as_ref().is_some_and(|key| key >= &cursor)
                    {
                        return Err(Failure::ReceiptInvalid);
                    }
                    previous = Some(cursor);
                }
                let next_after = if materials.len() > limit {
                    Some(AuthoredSourceCursorV1::from_material(&materials[limit - 1]))
                } else {
                    None
                };
                let sources = materials
                    .iter()
                    .take(limit)
                    .map(AuthoredSourceImportV1::summary)
                    .collect();
                Ok(AuthoredSourceReadResultV1::Listed {
                    sources,
                    next_after,
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuthoredSourceReadResultV1 {
    SnapshotNotFound,
    Listed {
        sources: Vec<AuthoredSourceSummaryV1>,
        next_after: Option<AuthoredSourceCursorV1>,
    },
    SectionNotFound {
        source: AuthoredSourceSummaryV1,
    },
    Found {
        source: AuthoredSourceSummaryV1,
        section: EvidenceSectionV1,
    },
}

pub struct ImportAuthoredSource;

impl Operation for ImportAuthoredSource {
    type Input = AuthoredSourceImportV1;
    type Output = AuthoredSourceReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.authored_source.import",
            "postgres_store",
            &[("input", "evidence.authored_source_import")],
            ("output", "evidence.authored_source_receipt"),
            Some("postgres.evidence.authored_source.import"),
        )
    }
}

pub struct ReadAuthoredSource;

impl Operation for ReadAuthoredSource {
    type Input = AuthoredSourceReadV1;
    type Output = AuthoredSourceReadResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.authored_source.read",
            "postgres_store",
            &[("input", "evidence.authored_source_read")],
            ("output", "evidence.authored_source_read_result"),
            Some("postgres.evidence.authored_source.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn material() -> AuthoredSourceImportV1 {
        AuthoredSourceImportV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            source_key: "customer-questions".into(),
            snapshot_key: "first".into(),
            origin: AuthoredSourceOriginV1::CustomerQuestion,
            origin_reference: "customer interview 1".into(),
            permission: DeclaredMaterialPermissionV1::InternalResearch,
            observed_at_utc_seconds: 123,
            text: format!("  Вопрос клиента\r\n{}  ", "ą🙂".repeat(3000)),
        }
    }

    #[test]
    fn exact_sections_and_scoped_identity() {
        let material = material();
        assert_eq!(material.validate("tenant"), Ok(()));
        assert_eq!(material.validate("foreign"), Err(Failure::AdmissionDenied));
        let summary = material.summary();
        assert!(summary.section_count > 1);
        let mut reconstructed = String::new();
        for order in 0..summary.section_count {
            let section = material.section(order).unwrap();
            assert_eq!(section.scope, material.scope);
            assert_eq!(section.source.source_key, "authored:customer-questions");
            assert_eq!(section.source.snapshot_ref, "first");
            assert_eq!(section.source.section_id, order.to_string());
            reconstructed.push_str(&section.text);
        }
        assert_eq!(reconstructed, material.text);
        assert!(material.section(summary.section_count).is_none());
    }

    #[test]
    fn list_preserves_cursor_and_rejects_foreign_or_unordered_rows() {
        let first = material();
        let mut second = first.clone();
        second.snapshot_key = "second".into();
        let mut request = AuthoredSourceReadV1 {
            scope: first.scope.clone(),
            selection: AuthoredSourceSelectionV1::ListSnapshots {
                source_key: Some(first.source_key.clone()),
                after: None,
                limit: 1,
            },
        };
        let cursor = AuthoredSourceCursorV1::from_material(&first);
        assert_eq!(
            request.read_result(vec![first.clone(), second.clone()], "tenant"),
            Ok(AuthoredSourceReadResultV1::Listed {
                sources: vec![first.summary()],
                next_after: Some(cursor.clone()),
            })
        );
        assert_eq!(
            request.read_result(vec![second.clone(), first.clone()], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        request.selection = AuthoredSourceSelectionV1::ListSnapshots {
            source_key: Some(first.source_key.clone()),
            after: Some(cursor),
            limit: 1,
        };
        assert_eq!(
            request.read_result(vec![second.clone()], "tenant"),
            Ok(AuthoredSourceReadResultV1::Listed {
                sources: vec![second.summary()],
                next_after: None,
            })
        );
        second.scope.site_key = "foreign-site".into();
        assert_eq!(
            request.read_result(vec![second], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
    }

    #[test]
    fn rejects_empty_invalid_and_oversized_material() {
        let mut material = material();
        material.text = "  ".into();
        assert_eq!(material.validate("tenant"), Err(Failure::InvalidInput));
        material.text = "x".repeat(MAX_TEXT_BYTES + 1);
        assert_eq!(material.validate("tenant"), Err(Failure::InvalidInput));
        material.text = "x".into();
        material.origin_reference = "".into();
        assert_eq!(material.validate("tenant"), Err(Failure::InvalidInput));
    }
}
