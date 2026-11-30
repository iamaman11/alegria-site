//! Access-bound, separately credentialed approval for an installed pure step.
//! This executable has no Temporal SDK, provider client, grant issuer or
//! business-root mutation. The business root and DBA principal policy must
//! already exist, under independently authenticated SQL LOGINs.
//!
//! A 30-second Worker HMAC proves the configured Access subject and exact
//! operation/input. It is not owner ValidateOnly, a grant, or a Start permit.

#[path = "../access_approval_json.rs"]
mod access_approval_json;
#[path = "../catalog.rs"]
mod catalog;
#[path = "../private_file.rs"]
mod private_file;

use std::{
    env,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    compile_inline_pure_step_v1, decode_admission_signing_key_v1,
    operation_dag_parent_workflow_id_v2, verify_signed_inline_pure_approval_v1,
    OneStepResourceLimitsV1, SignedInlinePurePreviewV1,
};
use sqlx::{types::Json, PgPool, Row};
use uuid::Uuid;

const ENABLE: &str = "ALEGRIA_ENABLE_ONE_STEP_ACCESS_APPROVER_V1";
const DSN: &str = "ONE_STEP_ACCESS_APPROVER_DATABASE_URL_FILE";
const CATALOG: &str = "ONE_STEP_ACCESS_APPROVER_TRUSTED_CATALOG_FILE";
const SIGNING_KEY: &str = "ONE_STEP_ACCESS_APPROVER_SIGNING_KEY_FILE";
const ISSUER: &str = "ONE_STEP_ACCESS_APPROVER_ISSUER";
const AUDIENCE: &str = "ONE_STEP_ACCESS_APPROVER_AUDIENCE";
const SUBJECT: &str = "ONE_STEP_ACCESS_APPROVER_SUBJECT";
const TENANT: &str = "ONE_STEP_ACCESS_APPROVER_TENANT_ID";
const CONTEXT: &str = "ONE_STEP_ACCESS_APPROVER_CONTEXT_KEY";
const POLICY: &str = "ONE_STEP_ACCESS_APPROVER_POLICY_ID";
const PRINCIPAL: &str = "ONE_STEP_ACCESS_APPROVER_PRINCIPAL_ID";

fn pinned(name: &str, max_len: usize) -> Result<String> {
    let value = env::var(name).context("missing independent approver configuration")?;
    ensure!(
        !value.is_empty()
            && value.len() <= max_len
            && value.trim() == value
            && !value.chars().any(char::is_control),
        "invalid independently installed approver configuration"
    );
    Ok(value)
}

fn verified_access_proof(
    bytes: &[u8],
    key: &[u8; 32],
    now: i64,
) -> Result<SignedInlinePurePreviewV1> {
    let issuer = pinned(ISSUER, 512)?;
    let audience = pinned(AUDIENCE, 512)?;
    let subject = pinned(SUBJECT, 256)?;
    // The Access identity is not read from the request as an SQL principal.
    verify_signed_inline_pure_approval_v1(bytes, key, &issuer, &audience, &subject, now)
        .context("Access-bound independent approval HMAC or scope invalid")
}

fn limits_for_pure_input(input_bytes: usize, currency: &str) -> Result<OneStepResourceLimitsV1> {
    ensure!(
        (1..=8192).contains(&input_bytes),
        "bounded pure input required"
    );
    ensure!(
        currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_uppercase()),
        "DBA policy has invalid charge currency"
    );
    Ok(OneStepResourceLimitsV1 {
        max_admitted_source_bytes: u32::try_from(input_bytes)?,
        max_effect_dispatches: 0,
        max_provider_requests: 0,
        currency_code: currency.to_owned(),
        max_charge_minor_units: 0,
    })
}

async fn restricted_approver_pool() -> Result<PgPool> {
    let bytes = private_file::read_private_file(Path::new(&pinned(DSN, 4096)?))?;
    let raw = String::from_utf8(bytes).context("approver DSN must be UTF-8")?;
    let dsn = raw.trim_end_matches(['\r', '\n']);
    ensure!(
        !dsn.is_empty() && dsn.trim() == dsn,
        "invalid independent approver DSN"
    );
    let pool = PgPool::connect(dsn)
        .await
        .context("approver SQL login unavailable")?;
    let row = sqlx::query(
        "SELECT current_user::text effective,session_user::text login,
                r.rolcanlogin enabled,r.rolinherit inherits,
                (r.rolsuper OR r.rolbypassrls OR r.rolcreaterole OR r.rolcreatedb
                 OR r.rolreplication) elevated,
                EXISTS(SELECT 1 FROM pg_catalog.pg_auth_members m
                       WHERE m.member=r.oid) memberships,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_one_step_request_approvals_v1','INSERT') approval_insert,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_one_step_request_grants_v1','INSERT') grant_insert,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_business_runs_v1','INSERT') root_insert,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_one_step_principal_policies_v1','INSERT') policy_insert,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_one_step_start_principals_v1','INSERT') start_policy_insert
         FROM pg_catalog.pg_roles r WHERE r.rolname=current_user"
    ).fetch_one(&pool).await?;
    ensure!(
        row.get::<String, _>("effective") == row.get::<String, _>("login")
            && row.get::<bool, _>("enabled")
            && !row.get::<bool, _>("inherits")
            && !row.get::<bool, _>("elevated")
            && !row.get::<bool, _>("memberships")
            && row.get::<bool, _>("approval_insert")
            && !row.get::<bool, _>("grant_insert")
            && !row.get::<bool, _>("root_insert")
            && !row.get::<bool, _>("policy_insert")
            && !row.get::<bool, _>("start_policy_insert"),
        "approver SQL role is not a standalone approval-only LOGIN"
    );
    // A column-only grant can bypass table-level privilege checks. A
    // dedicated approver cannot have ANY mutation on grant/root/provider data.
    let forbidden: Option<String> = sqlx::query_scalar(
        "SELECT n.nspname||'.'||c.relname
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
         WHERE n.nspname!='information_schema' AND n.nspname !~ '^pg_'
           AND c.relkind IN('r','p','v','m','f')
           AND (n.nspname,c.relname)<>
               ('pipeline','operation_dag_one_step_request_approvals_v1')
           AND (has_any_column_privilege(current_user,c.oid,'INSERT')
                OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                OR has_table_privilege(current_user,c.oid,'DELETE')
                OR has_table_privilege(current_user,c.oid,'TRUNCATE'))
         LIMIT 1",
    )
    .fetch_optional(&pool)
    .await?;
    ensure!(
        forbidden.is_none(),
        "approver has unrelated SQL mutation authority"
    );
    Ok(pool)
}

async fn approve_from_private_proof(path: &Path) -> Result<()> {
    ensure!(
        env::var(ENABLE).as_deref() == Ok("true"),
        "Access SQL approver disabled"
    );
    let proof_bytes = private_file::read_private_file(path)?;
    let key_bytes = private_file::read_private_file(Path::new(&pinned(SIGNING_KEY, 4096)?))?;
    let key = decode_admission_signing_key_v1(&key_bytes)?;
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let proof = verified_access_proof(&proof_bytes, &key, now)?;
    let tenant = pinned(TENANT, 128)?;
    let context = pinned(CONTEXT, 512)?;
    let principal = pinned(PRINCIPAL, 128)?;
    let policy = pinned(POLICY, 128)?;
    ensure!(
        principal == proof.subject,
        "Access subject differs from DBA policy principal"
    );
    let run_id = Uuid::parse_str(&proof.request_id)?;
    let installed = catalog::read_installed_catalog(Path::new(&pinned(CATALOG, 4096)?))?;
    let (run, expected) = compile_inline_pure_step_v1(
        &installed,
        &tenant,
        &proof.request_id,
        &proof.operation,
        proof.input_json.as_bytes(),
    )?;
    let parent = operation_dag_parent_workflow_id_v2(&proof.request_id);
    let pool = restricted_approver_pool().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout='15s'")
        .execute(&mut *tx)
        .await?;
    let tenant_login: Option<String> =
        sqlx::query_scalar("SELECT pipeline.current_session_tenant_v1()")
            .fetch_one(&mut *tx)
            .await?;
    ensure!(
        tenant_login.as_deref() == Some(tenant.as_str()),
        "approver SQL tenant mismatch"
    );
    // The SQL approver intentionally has NO SELECT on the DBA policy or
    // business root. Their sealed identities and budgets are checked by the
    // SECURITY DEFINER INSERT guard. A caller cannot query or spoof them.
    let limits = limits_for_pure_input(
        proof.input_json.len(),
        &pinned("ONE_STEP_ACCESS_APPROVER_CURRENCY_CODE", 3)?,
    )?;
    let event_id = Uuid::new_v4();
    let changed = sqlx::query(
        "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
           (authorization_event_id,request_id,run_id,tenant_id,principal_id,
            policy_id,context_key,operation_id,operation_revision,
            parent_workflow_id,plan_hash,expected_start,limits,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,
                clock_timestamp()+interval '3 minutes')",
    )
    .bind(event_id)
    .bind(run_id)
    .bind(run_id)
    .bind(&tenant)
    .bind(&principal)
    .bind(&policy)
    .bind(&context)
    .bind(proof.operation.id.as_str())
    .bind(i32::try_from(proof.operation.revision)?)
    .bind(&parent)
    .bind(run.plan.hash.as_str())
    .bind(Json(&expected))
    .bind(Json(&limits))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    ensure!(changed == 1, "approval event was not uniquely inserted");
    tx.commit().await.context("approval_phase_commit_unknown")?;
    println!(
        "{}",
        access_approval_json::approved(run_id, event_id, expected.plan_hash.as_str())
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if args.len() != 3 || args[1] != "--approve-access-proof-v1" {
        anyhow::bail!(
            "usage: one_step_access_approver --approve-access-proof-v1 ABSOLUTE_PRIVATE_PROOF"
        );
    }
    if let Err(failure) = approve_from_private_proof(Path::new(&args[2])).await {
        // SQL errors, private paths, Access identities and credentials must
        // never be echoed by a user-triggered approval path. A lost SQL COMMIT
        // acknowledgment is NOT refusal: a unique approval may now exist.
        let commit_unknown = failure
            .chain()
            .any(|cause| cause.to_string() == "approval_phase_commit_unknown");
        println!(
            "{}",
            if commit_unknown {
                access_approval_json::outcome_unknown()
            } else {
                access_approval_json::refused()
            }
        );
        anyhow::bail!("Access approval failed (redacted)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_exact_user_input_and_zero_effect() {
        let limits = limits_for_pure_input(67, "USD").unwrap();
        assert_eq!(limits.max_admitted_source_bytes, 67);
        assert_eq!(limits.max_provider_requests, 0);
        assert_eq!(limits.max_charge_minor_units, 0);
        assert!(limits_for_pure_input(0, "USD").is_err());
        assert!(limits_for_pure_input(8193, "USD").is_err());
        assert!(limits_for_pure_input(67, "usd").is_err());
    }

    #[test]
    fn lost_approval_commit_ack_is_never_reported_as_refusal() {
        let problem =
            anyhow::anyhow!("mock SQL ack missing").context("approval_phase_commit_unknown");
        assert!(problem
            .chain()
            .any(|cause| cause.to_string() == "approval_phase_commit_unknown"));
        assert!(access_approval_json::outcome_unknown().contains("approval_outcome_unknown"));
        assert!(!access_approval_json::outcome_unknown().contains("approval_refused"));
    }
}
