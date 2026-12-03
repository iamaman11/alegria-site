//! PostgreSQL-owned, tenant-scoped evidence observation for TR-06.
//! The read is not a trusted adjudication receipt or permission to write.
//! Only a separately credentialed caller may obtain this non-wire value.

use operation_protocol::{owner_content_hash, RunScope};
use sqlx::{PgPool, Row};
use thiserror::Error;
use truth_domain::operations::{
    BuildFactAssertionsInputV1, BuildFactAssertionsOutputV1, BuildFactAssertionsV1,
    FactAuthorityClassV1, FactFreshnessV1, FactSourcePolicyV1, FactSourceV1, PureTruthOperation,
};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum TruthSourceObservationError {
    #[error("invalid Truth source request scope or section identity")]
    InvalidRequest,
    #[error("Truth source reader is not an independent tenant LOGIN")]
    ReaderDenied,
    #[error("tenant source snapshot is missing, invalid or outside read bounds")]
    SourceUnavailable,
    #[error("stored source bytes differ from their exact hashes")]
    SnapshotHashMismatch,
    #[error("source policy lacks current independent curator confirmation")]
    PolicyNotConfirmed,
    #[error("confirmed source policy has unsupported authority fields")]
    InvalidPolicy,
    #[error("assertion source identity or text differs from PostgreSQL observation")]
    AssertionMismatch,
    #[error("PostgreSQL Truth source observation failed")]
    Database(#[source] sqlx::Error),
}

/// Private fields and no serde implementation: this is an in-process read
/// result. It cannot be manufactured by deserializing a public workflow DTO.
#[derive(Debug)]
pub struct PgTruthSourceObservation {
    scope: RunScope,
    context_key: String,
    source: FactSourceV1,
    section_text: String,
    section_hash: String,
    confirmation_id: Uuid,
    policy_hash: String,
    policy: FactSourcePolicyV1,
    freshness: FactFreshnessV1,
}

impl PgTruthSourceObservation {
    pub fn scope(&self) -> &RunScope {
        &self.scope
    }

    pub fn context_key(&self) -> &str {
        &self.context_key
    }

    pub fn source(&self) -> &FactSourceV1 {
        &self.source
    }

    pub fn section_text(&self) -> &str {
        &self.section_text
    }

    pub fn section_hash(&self) -> &str {
        &self.section_hash
    }

    pub fn confirmation_id(&self) -> Uuid {
        self.confirmation_id
    }

    pub fn policy_hash(&self) -> &str {
        &self.policy_hash
    }

    pub fn policy(&self) -> &FactSourcePolicyV1 {
        &self.policy
    }

    pub fn freshness(&self) -> FactFreshnessV1 {
        self.freshness
    }

    /// Check exact source/snapshot/text identity and revalidate every typed
    /// assertion with the existing builder. Semantic entailment, completeness
    /// and authorization remain separate gates.
    pub fn match_assertions(
        &self,
        assertions: &BuildFactAssertionsOutputV1,
    ) -> Result<(), TruthSourceObservationError> {
        if assertions.source != self.source
            || assertions.raw_text != self.section_text
            || !assertions.source_identity_present
            || !assertions.rejected.is_empty()
            || assertions.assertions.is_empty()
        {
            return Err(TruthSourceObservationError::AssertionMismatch);
        }
        let rebuilt = BuildFactAssertionsV1::evaluate(&BuildFactAssertionsInputV1 {
            source: self.source.clone(),
            raw_text: self.section_text.clone(),
            facts: assertions.assertions.clone(),
        });
        if &rebuilt != assertions {
            return Err(TruthSourceObservationError::AssertionMismatch);
        }
        Ok(())
    }
}

fn database_error(error: sqlx::Error) -> TruthSourceObservationError {
    if error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code == "42501")
    {
        TruthSourceObservationError::ReaderDenied
    } else {
        TruthSourceObservationError::Database(error)
    }
}

/// Read the canonical section and its actual parent under the independently
/// authenticated PostgreSQL LOGIN. The supplied run identity is correlation,
/// not a business-root attestation; a future effect must bind native History
/// and re-check current policy/snapshot under the existing transaction fence.
pub async fn observe_truth_source(
    pool: &PgPool,
    scope: &RunScope,
    context_key: &str,
    section_id: i64,
) -> Result<PgTruthSourceObservation, TruthSourceObservationError> {
    use TruthSourceObservationError as Error;

    if scope.tenant_id.trim().is_empty()
        || scope.run_id.trim().is_empty()
        || context_key.trim().is_empty()
        || section_id <= 0
    {
        return Err(Error::InvalidRequest);
    }
    let row = sqlx::query("SELECT * FROM pipeline.observe_truth_source_v1($1,$2,$3)")
        .bind(&scope.tenant_id)
        .bind(context_key)
        .bind(section_id)
        .fetch_optional(pool)
        .await
        .map_err(database_error)?
        .ok_or(Error::SourceUnavailable)?;

    let raw_html: String = row.try_get("raw_html").map_err(database_error)?;
    let page_hash: String = row.try_get("page_hash").map_err(database_error)?;
    let section_text: String = row.try_get("section_text").map_err(database_error)?;
    let section_hash: String = row.try_get("section_hash").map_err(database_error)?;
    if owner_content_hash(raw_html.as_bytes()) != page_hash
        || owner_content_hash(section_text.as_bytes()) != section_hash
    {
        return Err(Error::SnapshotHashMismatch);
    }
    let confirmation_id: Uuid = row
        .try_get::<Option<Uuid>, _>("confirmation_id")
        .map_err(database_error)?
        .ok_or(Error::PolicyNotConfirmed)?;
    let policy_hash: String = row.try_get("policy_hash").map_err(database_error)?;
    let authority_class: String = row.try_get("authority_class").map_err(database_error)?;
    let authority_class = match authority_class.as_str() {
        "primary_authority" => FactAuthorityClassV1::PrimaryAuthority,
        "delegated_authority" => FactAuthorityClassV1::DelegatedAuthority,
        "official_publisher" => FactAuthorityClassV1::OfficialPublisher,
        "editorial" => FactAuthorityClassV1::Editorial,
        "agency" => FactAuthorityClassV1::Agency,
        "forum" => FactAuthorityClassV1::Forum,
        "unknown" => FactAuthorityClassV1::Unknown,
        _ => return Err(Error::InvalidPolicy),
    };
    let trust_level: i32 = row.try_get("trust_level").map_err(database_error)?;
    let group: String = row
        .try_get("independence_group_key")
        .map_err(database_error)?;
    if !(1..=5).contains(&trust_level) || group.trim().is_empty() {
        return Err(Error::InvalidPolicy);
    }
    let freshness: String = row.try_get("freshness").map_err(database_error)?;
    let freshness = match freshness.as_str() {
        "fresh" => FactFreshnessV1::Fresh,
        "stale" => FactFreshnessV1::Stale,
        "unknown" => FactFreshnessV1::Unknown,
        _ => return Err(Error::InvalidPolicy),
    };
    let page_id: i64 = row.try_get("page_id").map_err(database_error)?;
    let source_key: String = row.try_get("source_key").map_err(database_error)?;

    Ok(PgTruthSourceObservation {
        scope: scope.clone(),
        context_key: context_key.to_owned(),
        source: FactSourceV1 {
            source_key,
            snapshot_ref: format!("pg-page:{page_id}:{page_hash}"),
            section_id: section_id.to_string(),
        },
        section_text,
        section_hash,
        confirmation_id,
        policy_hash,
        policy: FactSourcePolicyV1 {
            authority_class,
            trust_level: trust_level as u8,
            independence_group_key: Some(group),
        },
        freshness,
    })
}
