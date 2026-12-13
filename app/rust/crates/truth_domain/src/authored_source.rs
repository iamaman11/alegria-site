//! Authored materials are immutable observations, never verified facts.
//! The existing PostgreSQL owner authenticates scope and persists exact bytes.

use media_asset_contracts::{MaterializedMediaRefV1, MaterializedMediaV1, MediaFormatV1};
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::knowledge_model::{EvidenceSectionV1, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use crate::operations::FactSourceV1;
pub use source_section_contracts::OfficeFormatV1;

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

/// Hash the exact UTF-8 bytes with the same domain separator as PostgreSQL.
fn identity_hash(domain: &str, value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digest = Sha256::new();
    digest.update(domain.as_bytes());
    digest.update(b":");
    digest.update(value.as_bytes());
    let mut key = String::with_capacity(64);
    for &byte in digest.finalize().iter() {
        key.push(char::from(HEX[usize::from(byte >> 4)]));
        key.push(char::from(HEX[usize::from(byte & 15)]));
    }
    key
}

impl AuthoredSourceOriginV1 {
    pub fn source_key(self, origin_reference: &str) -> String {
        let domain = match self {
            Self::AuthorStatement => "author_statement",
            Self::CustomerQuestion => "customer_question",
            Self::SuppliedDocument => "supplied_document",
        };
        identity_hash(domain, origin_reference)
    }
}

/// Source identity is derived from declared origin and its stable reference.
/// Snapshot identity is derived from exact content and usage permission.
/// A fresh observation of unchanged material retains the same snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceImportV1 {
    pub scope: KnowledgeScopeV1,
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
        if !bounded_reference(&self.origin_reference)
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

    /// Caller-authored material cannot claim a receipt-backed PDF identity.
    /// The PDF owner uses the common material validator after extraction.
    pub fn validate_authored_input(&self, tenant: &str) -> Result<(), Failure> {
        self.validate(tenant)?;
        if self.origin_reference.starts_with("media-pdf:")
            || self.origin_reference.starts_with("media-office:")
        {
            return Err(Failure::AdmissionDenied);
        }
        Ok(())
    }

    pub fn source_key(&self) -> String {
        self.origin.source_key(&self.origin_reference)
    }

    pub fn snapshot_key(&self) -> String {
        let domain = match self.permission {
            DeclaredMaterialPermissionV1::InternalResearch => "internal_research",
            DeclaredMaterialPermissionV1::ReproductionPermitted => "reproduction_permitted",
        };
        identity_hash(domain, &self.text)
    }

    pub fn summary(&self) -> AuthoredSourceSummaryV1 {
        AuthoredSourceSummaryV1 {
            scope: self.scope.clone(),
            source_key: self.source_key(),
            snapshot_key: self.snapshot_key(),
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
                source_key: format!("authored:{}", self.source_key()),
                snapshot_ref: self.snapshot_key(),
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

impl AuthoredSourceSummaryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        fn hash_valid(value: &str) -> bool {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }

        if !self.scope.valid_for(tenant)
            || !bounded_reference(&self.origin_reference)
            || self.source_key != self.origin.source_key(&self.origin_reference)
            || !hash_valid(&self.snapshot_key)
            || !hash_valid(&self.content_hash)
            || !(1..=65).contains(&self.section_count)
            || !(1..=i64::MAX as u64).contains(&self.observed_at_utc_seconds)
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredSourceReceiptV1 {
    pub source: AuthoredSourceSummaryV1,
    pub dispatch_key: String,
}

/// Import a caller-supplied document from an independently confirmed media
/// receipt. The caller cannot supply extracted text, a manifest or a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuppliedPdfImportV1 {
    pub scope: KnowledgeScopeV1,
    pub original: MaterializedMediaRefV1,
    pub permission: DeclaredMaterialPermissionV1,
    pub observed_at_utc_seconds: u64,
}

impl SuppliedPdfImportV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.original.valid() || !(1..=i64::MAX as u64).contains(&self.observed_at_utc_seconds)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    /// The original identifier records the immutable materialization and its
    /// digest, not a fictional public URL. Each independently materialized
    /// file is its own supplied document. This does not grant source authority.
    pub fn prepare_material(
        &self,
        tenant: &str,
        resolved: &MaterializedMediaV1,
        sections: &source_section_contracts::DocumentSectionsV1,
    ) -> Result<AuthoredSourceImportV1, Failure> {
        self.validate(tenant)?;
        prepare_supplied_material(
            tenant,
            &self.scope,
            &self.original,
            self.permission,
            self.observed_at_utc_seconds,
            MediaFormatV1::Pdf,
            "media-pdf:",
            resolved,
            sections,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_supplied_material(
    tenant: &str,
    scope: &KnowledgeScopeV1,
    original: &MaterializedMediaRefV1,
    permission: DeclaredMaterialPermissionV1,
    observed_at_utc_seconds: u64,
    expected_format: MediaFormatV1,
    prefix: &str,
    resolved: &MaterializedMediaV1,
    sections: &source_section_contracts::DocumentSectionsV1,
) -> Result<AuthoredSourceImportV1, Failure> {
    let context = format!("site|{}", scope.site_key);
    if &resolved.reference != original
        || resolved.manifest.inspection.format != expected_format
        || resolved
            .manifest
            .validate_identity(tenant, &context)
            .is_err()
    {
        return Err(Failure::ReceiptInvalid);
    }
    if sections.sections.is_empty() {
        return Err(Failure::InvalidInput);
    }
    let mut text = String::new();
    for (order, section) in sections.sections.iter().enumerate() {
        if section.section_order != order
            || section.content_md.trim().is_empty()
            || section.content_hash
                != blake3::hash(section.content_md.as_bytes())
                    .to_hex()
                    .as_str()
        {
            return Err(Failure::ReceiptInvalid);
        }
        // Page labels identify extraction boundaries; they are not facts
        // asserted by the document. Preserve the native extracted text.
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&section.heading_path);
        text.push_str("\n");
        text.push_str(&section.content_md);
        if text.len() > MAX_TEXT_BYTES {
            return Err(Failure::ResultTooLarge);
        }
    }
    let material = AuthoredSourceImportV1 {
        scope: scope.clone(),
        origin: AuthoredSourceOriginV1::SuppliedDocument,
        origin_reference: format!(
            "{prefix}{}:{}:{}",
            original.run_id,
            original.dispatch_key,
            resolved.manifest.inspection.content_hash
        ),
        permission: permission,
        observed_at_utc_seconds: observed_at_utc_seconds,
        text,
    };
    material.validate(tenant)?;
    material.summary().validate(tenant)?;
    Ok(material)
}

pub struct ImportSuppliedPdf;

impl Operation for ImportSuppliedPdf {
    type Input = SuppliedPdfImportV1;
    type Output = AuthoredSourceReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.supplied_pdf.import",
            "postgres_store",
            &[("input", "evidence.supplied_pdf_import")],
            ("output", "evidence.authored_source_receipt"),
            Some("postgres.evidence.authored_source.import"),
        )
    }
}


/// Import a confirmed, private OOXML materialization. The package type is
/// explicit and independently checked against the exact original bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuppliedOfficeImportV1 {
    pub scope: KnowledgeScopeV1,
    pub original: MaterializedMediaRefV1,
    pub permission: DeclaredMaterialPermissionV1,
    pub observed_at_utc_seconds: u64,
    pub format: OfficeFormatV1,
}

impl SuppliedOfficeImportV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.original.valid() || !(1..=i64::MAX as u64).contains(&self.observed_at_utc_seconds)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn prepare_material(
        &self,
        tenant: &str,
        resolved: &MaterializedMediaV1,
        sections: &source_section_contracts::DocumentSectionsV1,
    ) -> Result<AuthoredSourceImportV1, Failure> {
        self.validate(tenant)?;
        let prefix = format!("media-office:{}:", self.format.label());
        prepare_supplied_material(
            tenant,
            &self.scope,
            &self.original,
            self.permission,
            self.observed_at_utc_seconds,
            MediaFormatV1::Unknown,
            &prefix,
            resolved,
            sections,
        )
    }
}

pub struct ImportSuppliedOffice;

impl Operation for ImportSuppliedOffice {
    type Input = SuppliedOfficeImportV1;
    type Output = AuthoredSourceReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "evidence.supplied_office.import",
            "postgres_store",
            &[("input", "evidence.supplied_office_import")],
            ("output", "evidence.authored_source_receipt"),
            Some("postgres.evidence.authored_source.import"),
        )
    }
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
            origin: AuthoredSourceOriginV1::CustomerQuestion,
            origin_reference: "customer interview 1".into(),
            permission: DeclaredMaterialPermissionV1::InternalResearch,
            observed_at_utc_seconds: 123,
            text: format!("  Вопрос клиента\r\n{}  ", "ą🙂".repeat(3000)),
        }
    }

    #[test]
    fn reserved_pdf_identity_is_only_valid_for_prepared_material() {
        let mut material = material();
        assert_eq!(material.validate_authored_input("tenant"), Ok(()));
        material.origin_reference = "media-pdf:forged".into();
        assert_eq!(material.validate("tenant"), Ok(()));
        assert_eq!(
            material.validate_authored_input("tenant"),
            Err(Failure::AdmissionDenied)
        );
    }

    #[test]
    fn exact_sections_and_scoped_identity() {
        let material = material();
        assert_eq!(material.validate("tenant"), Ok(()));
        assert_eq!(material.validate("foreign"), Err(Failure::AdmissionDenied));
        let summary = material.summary();
        assert_eq!(summary.validate("tenant"), Ok(()));
        assert_eq!(summary.validate("foreign"), Err(Failure::ReceiptInvalid));
        let mut forged = summary.clone();
        forged.source_key = "a".repeat(64);
        assert_eq!(forged.validate("tenant"), Err(Failure::ReceiptInvalid));
        assert!(summary.section_count > 1);
        let mut reconstructed = String::new();
        for order in 0..summary.section_count {
            let section = material.section(order).unwrap();
            assert_eq!(section.scope, material.scope);
            assert_eq!(
                section.source.source_key,
                format!("authored:{}", summary.source_key)
            );
            assert_eq!(section.source.snapshot_ref, summary.snapshot_key);
            assert_eq!(section.source.section_id, order.to_string());
            reconstructed.push_str(&section.text);
        }
        assert_eq!(reconstructed, material.text);
        assert!(material.section(summary.section_count).is_none());
    }

    #[test]
    fn automatic_identity_distinguishes_content_from_observation() {
        let original = material();
        let mut next = original.clone();
        next.observed_at_utc_seconds += 1;
        assert_eq!(original.source_key(), next.source_key());
        assert_eq!(original.snapshot_key(), next.snapshot_key());
        next.text.push('!');
        assert_eq!(original.source_key(), next.source_key());
        assert_ne!(original.snapshot_key(), next.snapshot_key());
        next = original.clone();
        next.permission = DeclaredMaterialPermissionV1::ReproductionPermitted;
        assert_ne!(original.snapshot_key(), next.snapshot_key());
        next = original.clone();
        next.origin = AuthoredSourceOriginV1::SuppliedDocument;
        assert_ne!(original.source_key(), next.source_key());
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
