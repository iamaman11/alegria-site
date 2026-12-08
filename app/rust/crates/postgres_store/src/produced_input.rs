//! Technical persistence for an independently History-attested Produced port.
//! No subject DTO, Temporal client, or authorization issuance belongs here.
use operation_protocol::{OwnerInvocationV1, PortId, ProducedArtifactEvidenceV1};
use sqlx::{types::Json, PgPool};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProducedInputFailure {
    Denied,
    GovernancePending,
    EvidenceInvalid,
    DatabaseUnavailable,
}

fn classify(error: sqlx::Error) -> ProducedInputFailure {
    let code = error.as_database_error().and_then(|db| db.code());
    eprintln!(
        "PG_PRODUCED_INPUT_SQLSTATE={}",
        code.as_deref().unwrap_or("transport")
    );
    match code.as_deref() {
        Some("AV001" | "42501") => ProducedInputFailure::Denied,
        Some("P0002") => ProducedInputFailure::GovernancePending,
        Some("AV003" | "23505") => ProducedInputFailure::EvidenceInvalid,
        _ => ProducedInputFailure::DatabaseUnavailable,
    }
}

/// The caller must independently verify the exact invocation and producer
/// in server History. Only the existing restricted History login has EXECUTE.
pub async fn record(
    pool: &PgPool,
    invocation: &OwnerInvocationV1,
    parent_start: &[u8],
    port: &PortId,
    evidence: &ProducedArtifactEvidenceV1,
) -> Result<(), ProducedInputFailure> {
    let checked = &invocation.checked_dispatch;
    let bound = invocation
        .bound_inputs
        .get(port)
        .ok_or(ProducedInputFailure::EvidenceInvalid)?;
    if bound.produced_evidence.as_ref() != Some(evidence) {
        return Err(ProducedInputFailure::EvidenceInvalid);
    }
    let run_id = Uuid::parse_str(&checked.scope.run_id)
        .map_err(|_| ProducedInputFailure::EvidenceInvalid)?;
    let revision = i32::try_from(bound.artifact.schema.revision)
        .map_err(|_| ProducedInputFailure::EvidenceInvalid)?;
    let recorded: bool = sqlx::query_scalar(
        "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(run_id)
    .bind(&invocation.parent.run_id)
    .bind(parent_start)
    .bind(checked.instance.as_str())
    .bind(port.as_str())
    .bind(bound.artifact.schema.id.as_str())
    .bind(revision)
    .bind(&bound.artifact.payload)
    .bind(Json(evidence))
    .fetch_one(pool)
    .await
    .map_err(classify)?;
    if !recorded {
        return Err(ProducedInputFailure::EvidenceInvalid);
    }
    Ok(())
}
