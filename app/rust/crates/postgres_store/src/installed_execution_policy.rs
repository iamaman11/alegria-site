//! Function-only PostgreSQL adapter for installed local execution policy.
//! This accepts a compiled run, not arbitrary SQL or caller-supplied grants.
//! Catalog preflight and Temporal Start remain the caller's responsibility.

use operation_protocol::OperationDagRunV6;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRunAdmission {
    NewlyAuthorized,
    /// Exact existing identity; reconcile original History, do not Start.
    AlreadyRecorded,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstalledPolicyFailure {
    #[error("invalid compiled local run identity")]
    InvalidRun,
    #[error("installed policy or exact request identity denied")]
    Denied,
    #[error("policy admission outcome unknown; reconcile original request before Start")]
    OutcomeUnknown,
}

/// The pool must use the dedicated installed-policy Start LOGIN, not an
/// owner writer or administrative connection. PostgreSQL enforces this.
/// Context and principal are taken from the authenticated installation.
pub async fn authorize_local_run(
    pool: &PgPool,
    context: &str,
    principal: &str,
    run: &OperationDagRunV6,
) -> Result<LocalRunAdmission, InstalledPolicyFailure> {
    let run_id =
        Uuid::parse_str(&run.plan.scope.run_id).map_err(|_| InstalledPolicyFailure::InvalidRun)?;
    if run_id.is_nil()
        || run_id.to_string() != run.plan.scope.run_id
        || run.plan.allowed_effects.is_empty()
        || context.is_empty()
        || principal.is_empty()
    {
        return Err(InstalledPolicyFailure::InvalidRun);
    }
    let bytes = serde_json::to_vec(run).map_err(|_| InstalledPolicyFailure::InvalidRun)?;
    let admitted: bool =
        sqlx::query_scalar("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id)
            .bind(context)
            .bind(principal)
            .bind(bytes)
            .fetch_one(pool)
            .await
            .map_err(|error| {
                if matches!(
                    error
                        .as_database_error()
                        .and_then(|db| db.code())
                        .as_deref(),
                    Some("AV001" | "42501")
                ) {
                    InstalledPolicyFailure::Denied
                } else {
                    InstalledPolicyFailure::OutcomeUnknown
                }
            })?;
    Ok(if admitted {
        LocalRunAdmission::NewlyAuthorized
    } else {
        LocalRunAdmission::AlreadyRecorded
    })
}
