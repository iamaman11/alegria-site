//! PostgreSQL-owned, tenant-scoped evidence observation for TR-06.
//! The read is not a trusted adjudication receipt or permission to write.
//! Only a separately credentialed caller may obtain this non-wire value.

use operation_protocol::{
    decode_unique_schema_json, owner_content_hash, AdmittedArtifactV1, ArtifactBinding, Operation,
    OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PlanHash,
    PortId, RunScope, TrustedRouteCatalog, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgRow, PgPool, Row};
use thiserror::Error;
use truth_domain::operations::{
    BuildFactAssertionsInputV1, BuildFactAssertionsOutputV1, BuildFactAssertionsV1,
    FactAuthorityClassV1, FactFreshnessV1, FactSourcePolicyV1, FactSourceV1, PureTruthOperation,
};
use truth_domain::source_observation_contract::{
    HtmlSnapshotV1, ObserveTruthSourceV1, TruthSourceLookupV1, TruthSourceObservationV1,
    TruthSourceReadFailureV1, HTML_PORT, INPUT_PORT, OUTPUT_PORT,
};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum TruthSourceObservationError {
    #[error("invalid Truth source request scope or section identity")]
    InvalidRequest,
    #[error("Truth source reader is not an independent tenant LOGIN")]
    ReaderDenied,
    #[error("no live independent business root matches tenant, context, run and plan")]
    BusinessRunDenied,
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
    section_order: usize,
    heading_path: String,
    heading_level: usize,
    section_type: String,
    raw_html: String,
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
    match error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
    {
        Some("42501") => TruthSourceObservationError::ReaderDenied,
        Some("AV001") => TruthSourceObservationError::BusinessRunDenied,
        _ => TruthSourceObservationError::Database(error),
    }
}

/// Typed input for the run-bound reader. Equality with actual Temporal
/// History must be established by the future owner Activity, not by serde.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TruthSourceRunRequestV1 {
    pub scope: RunScope,
    pub context_key: String,
    pub plan_hash: PlanHash,
    pub section_id: i64,
}

impl TruthSourceRunRequestV1 {
    pub fn validate(&self) -> Result<Uuid, TruthSourceObservationError> {
        use TruthSourceObservationError as Error;

        let run_id = Uuid::parse_str(&self.scope.run_id).map_err(|_| Error::InvalidRequest)?;
        let digest = self.plan_hash.as_str();
        if run_id.is_nil()
            || run_id.to_string() != self.scope.run_id
            || self.scope.tenant_id.trim().is_empty()
            || self.scope.tenant_id.trim() != self.scope.tenant_id
            || self.context_key.trim().is_empty()
            || self.context_key.trim() != self.context_key
            || self.section_id <= 0
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::InvalidRequest);
        }
        Ok(run_id)
    }
}

/// Non-wire proof of one PostgreSQL observation from a live business root.
/// Not a bearer token, not a Temporal receipt, and not a write authorization.
#[derive(Debug)]
pub struct PgRunTruthSourceObservation {
    plan_hash: PlanHash,
    observation: PgTruthSourceObservation,
}

impl PgRunTruthSourceObservation {
    pub fn plan_hash(&self) -> &PlanHash {
        &self.plan_hash
    }

    pub fn observation(&self) -> &PgTruthSourceObservation {
        &self.observation
    }
}

pub async fn observe_truth_source_for_run(
    pool: &PgPool,
    request: &TruthSourceRunRequestV1,
) -> Result<PgRunTruthSourceObservation, TruthSourceObservationError> {
    let run_id = request.validate()?;
    let row = sqlx::query("SELECT * FROM pipeline.observe_truth_source_for_run_v1($1,$2,$3,$4,$5)")
        .bind(&request.scope.tenant_id)
        .bind(&request.context_key)
        .bind(run_id)
        .bind(request.plan_hash.as_str())
        .bind(request.section_id)
        .fetch_optional(pool)
        .await
        .map_err(database_error)?
        .ok_or(TruthSourceObservationError::SourceUnavailable)?;
    let observation = decode_observation(
        row,
        &request.scope,
        &request.context_key,
        request.section_id,
    )?;
    Ok(PgRunTruthSourceObservation {
        plan_hash: request.plan_hash.clone(),
        observation,
    })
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
    decode_observation(row, scope, context_key, section_id)
}

fn decode_observation(
    row: PgRow,
    scope: &RunScope,
    context_key: &str,
    section_id: i64,
) -> Result<PgTruthSourceObservation, TruthSourceObservationError> {
    use TruthSourceObservationError as Error;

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
    let section_order: i32 = row.try_get("section_order").map_err(database_error)?;
    let heading_level: i16 = row.try_get("heading_level").map_err(database_error)?;
    let heading_path: String = row.try_get("heading_path").map_err(database_error)?;
    let section_type: String = row.try_get("section_type").map_err(database_error)?;
    if section_order < 0 || !(0..=4).contains(&heading_level) || heading_path.trim().is_empty() {
        return Err(Error::SourceUnavailable);
    }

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
        section_order: section_order as usize,
        heading_path,
        heading_level: heading_level as usize,
        section_type,
        raw_html,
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

/// Decode the actual typed lookup rather than an arbitrary SQL/owner command.
/// The plan hash is taken from the checked dispatch, never from a literal.
fn lookup_request(
    scope: &RunScope,
    plan_hash: &PlanHash,
    payload: &[u8],
) -> Result<TruthSourceRunRequestV1, TruthSourceReadFailureV1> {
    if payload.len() > DAG_MAX_INPUT_BYTES {
        return Err(TruthSourceReadFailureV1::InvalidRequest);
    }
    let value =
        decode_unique_schema_json(payload).map_err(|_| TruthSourceReadFailureV1::InvalidRequest)?;
    let lookup: TruthSourceLookupV1 =
        serde_json::from_value(value).map_err(|_| TruthSourceReadFailureV1::InvalidRequest)?;
    let request = TruthSourceRunRequestV1 {
        scope: scope.clone(),
        context_key: lookup.context_key,
        plan_hash: plan_hash.clone(),
        section_id: lookup.section_id,
    };
    request
        .validate()
        .map_err(|_| TruthSourceReadFailureV1::InvalidRequest)?;
    Ok(request)
}

pub fn validate_truth_source_preflight(
    request: &OwnerValidationRequestV1,
) -> anyhow::Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let contract = ObserveTruthSourceV1::contract();
    anyhow::ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty(),
        "Truth source preflight rejected unknown contract, command or Produced lookup"
    );
    let bound = request
        .external_inputs
        .get(&PortId::from(INPUT_PORT))
        .ok_or_else(|| anyhow::anyhow!("Truth source lookup missing"))?;
    lookup_request(&request.scope, &request.plan_hash, &bound.payload)
        .map_err(|failure| anyhow::anyhow!(failure.code()))?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

/// Structural check in the deterministic Workflow, repeated in the Activity
/// with the independently installed route catalog and actual History.
pub fn validate_truth_source_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<TruthSourceRunRequestV1, TruthSourceReadFailureV1> {
    use TruthSourceReadFailureV1 as Failure;

    let contract = ObserveTruthSourceV1::contract();
    let checked = &invocation.checked_dispatch;
    if checked.operation != contract.reference
        || checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 1
    {
        return Err(Failure::InvalidRequest);
    }
    let port = PortId::from(INPUT_PORT);
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidRequest)?;
    if !matches!(&bound.source, ArtifactBinding::External { artifact }
        if artifact == &bound.artifact_id)
        || bound.produced_evidence.is_some()
        || bound.artifact.scope != checked.scope
        || bound.artifact.schema != contract.inputs[&port]
    {
        return Err(Failure::InvalidRequest);
    }
    lookup_request(&checked.scope, &checked.plan_hash, &bound.artifact.payload)
}

impl From<TruthSourceObservationError> for TruthSourceReadFailureV1 {
    fn from(error: TruthSourceObservationError) -> Self {
        match error {
            TruthSourceObservationError::InvalidRequest => Self::InvalidRequest,
            TruthSourceObservationError::ReaderDenied => Self::ReaderDenied,
            TruthSourceObservationError::BusinessRunDenied => Self::BusinessRunDenied,
            TruthSourceObservationError::SourceUnavailable => Self::SourceUnavailable,
            TruthSourceObservationError::SnapshotHashMismatch => Self::SnapshotHashMismatch,
            TruthSourceObservationError::PolicyNotConfirmed => Self::PolicyNotConfirmed,
            TruthSourceObservationError::InvalidPolicy => Self::InvalidPolicy,
            TruthSourceObservationError::AssertionMismatch => Self::AssertionMismatch,
            TruthSourceObservationError::Database(_) => Self::Database,
        }
    }
}

/// Called only after independently observed actual Temporal History.
/// The result is a read observation, not an immutable PG write receipt.
/// The caller cannot provide authority policy, freshness or source bytes.
pub async fn execute_truth_source_owner(
    pool: &PgPool,
    invocation: &OwnerInvocationV1,
    catalog: &TrustedRouteCatalog,
) -> Result<OwnerResultV1, TruthSourceReadFailureV1> {
    use TruthSourceReadFailureV1 as Failure;

    invocation
        .verify_integrity(catalog)
        .map_err(|_| Failure::InvalidRequest)?;
    let request = validate_truth_source_invocation(invocation)?;
    let observed = observe_truth_source_for_run(pool, &request).await?;
    let source = observed.observation();
    let output = TruthSourceObservationV1 {
        context_key: source.context_key().to_owned(),
        source: source.source().clone(),
        section_text: source.section_text().to_owned(),
        section_hash: source.section_hash().to_owned(),
        section_order: source.section_order,
        heading_path: source.heading_path.clone(),
        heading_level: source.heading_level,
        section_type: source.section_type.clone(),
        confirmation_id: source.confirmation_id().to_string(),
        policy_hash: source.policy_hash().to_owned(),
        policy: source.policy().clone(),
        freshness: source.freshness(),
    };
    let payload = serde_json::to_vec(&output).map_err(|_| Failure::InvalidRequest)?;
    let html_payload = serde_json::to_vec(&HtmlSnapshotV1 {
        url: source.source().source_key.clone(),
        html: source.raw_html.clone(),
    })
    .map_err(|_| Failure::InvalidRequest)?;
    // OwnerResult serializes bytes as an array; bound the entire envelope too.
    if payload.len().saturating_add(html_payload.len()) > DAG_MAX_RESULT_BYTES {
        return Err(Failure::ResultTooLarge);
    }
    let receipt_bytes = serde_json::to_vec(&(
        "pg.truth_source.observed_v1",
        &invocation.checked_dispatch.execution_key,
        observed.plan_hash(),
        &output.confirmation_id,
        owner_content_hash(&payload),
        owner_content_hash(&html_payload),
    ))
    .map_err(|_| Failure::InvalidRequest)?;
    let contract = ObserveTruthSourceV1::contract();
    let port = PortId::from(OUTPUT_PORT);
    let html = PortId::from(HTML_PORT);
    let result = OwnerResultV1 {
        dispatch_execution_key: invocation.checked_dispatch.execution_key.clone(),
        outputs: std::collections::BTreeMap::from([
            (
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: request.scope.clone(),
                    provenance: "pg.truth_source.observed_v1".into(),
                    payload,
                },
            ),
            (
                html.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&html].clone(),
                    scope: request.scope,
                    provenance: "pg.truth_source.observed_v1".into(),
                    payload: html_payload,
                },
            ),
        ]),
        receipt_bytes,
    };
    operation_protocol::enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Truth source result")
        .map_err(|_| Failure::ResultTooLarge)?;
    result
        .verify_integrity(&invocation.checked_dispatch, catalog)
        .map_err(|_| Failure::InvalidRequest)?;
    Ok(result)
}
