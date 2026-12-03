//! Existing generic PG owner, with a separately credentialed read-only role.
//! No new server or execution queue. The Activity independently fetches
//! actual native Temporal parent/child History before any evidence read.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    Operation, OwnerInvocationV1, OwnerResultV1, PinnedOwnerRouteV1, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
};
use postgres_store::truth_source_observation::execute_truth_source_owner;
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use truth_domain::operation_owner_schema_json::pg_truth_source_owner_schema;
use truth_domain::source_observation_contract::{ObserveTruthSourceV1, TruthSourceReadFailureV1};

fn compiled_route(build_id: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build_id.len() == 40
            && build_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build_id.bytes().any(|byte| byte != b'0'),
        "Truth source owner build must be an immutable source SHA"
    );
    let contract = ObserveTruthSourceV1::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build_id.into(),
    })
}

pub fn catalog_document(build_id: &str) -> Result<serde_json::Value> {
    Ok(serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": ObserveTruthSourceV1::contract(),
            "route": compiled_route(build_id)?,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": pg_truth_source_owner_schema()?,
        }],
    }))
}

/// Existing PG catalog export boundary, not a second catalog authority.
pub fn manual_editorial_catalog_document(build_id: &str) -> Result<serde_json::Value> {
    let contract =
        editorial_core::editorial_effect_contracts::SubmitManualEditorialDraft::contract();
    let schemas = editorial_core::operation_owner_schema_json::editorial_effect_owner_schemas()?;
    Ok(serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": contract,
            "route": super::manual_editorial_owner::compiled_route(build_id)?,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": schemas[&contract.reference],
        }],
    }))
}

pub(crate) struct TruthSourceReader {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl TruthSourceReader {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_TRUTH_SOURCE_READER_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let path = Path::new(&path);
        ensure!(
            path.is_absolute(),
            "Truth reader DSN must be an absolute private file"
        );
        let metadata = std::fs::symlink_metadata(path)?;
        ensure!(
            metadata.file_type().is_file(),
            "Truth reader DSN must be a regular file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "Truth reader DSN must not be accessible to group or others"
            );
        }
        let url = std::fs::read_to_string(path)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Truth reader DSN is blank or malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .context("connect independent Truth source reader")?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "Truth reader must be a separate native LOGIN"
        );
        let reader_rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.observe_truth_source_for_run_v1(text,text,uuid,text,bigint)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE')",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            reader_rights,
            "Truth reader role is not separately provisioned"
        );
        let build_id = std::env::var("WORKER_BUILD_ID")?;
        let catalog_path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Truth source reader requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog_path))?;
        let contract = ObserveTruthSourceV1::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![compiled_route(&build_id)?],
            "installed Truth source route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &pg_truth_source_owner_schema()?)?;
        Ok(Some(Self {
            pool,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn observe(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        use TruthSourceReadFailureV1 as Failure;

        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(super::activity_terminal(Failure::HistoryUnverified.code()));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| super::activity_terminal(Failure::HistoryUnverified.code()))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| super::activity_terminal(Failure::HistoryUnverified.code()))?,
        };
        temporal_owner_history::attest_owner_invocation(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
        )
        .await
        .map_err(|_| super::activity_terminal(Failure::HistoryUnverified.code()))?;
        execute_truth_source_owner(&self.pool, invocation, &self.routes)
            .await
            .map_err(|failure| super::activity_terminal(failure.code()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_editorial_exports_only_its_exact_effect_contract() {
        let build_id = "a".repeat(40);
        let document = manual_editorial_catalog_document(&build_id).unwrap();
        let entries = document["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        let contract =
            editorial_core::editorial_effect_contracts::SubmitManualEditorialDraft::contract();
        let schemas =
            editorial_core::operation_owner_schema_json::editorial_effect_owner_schemas().unwrap();
        assert_eq!(
            entries[0]["contract"],
            serde_json::to_value(&contract).unwrap()
        );
        assert_eq!(
            entries[0]["owner_schema"],
            serde_json::to_value(&schemas[&contract.reference]).unwrap()
        );
        assert_eq!(
            entries[0]["route"],
            serde_json::to_value(
                super::super::manual_editorial_owner::compiled_route(&build_id).unwrap()
            )
            .unwrap()
        );
        assert!(manual_editorial_catalog_document("development").is_err());
    }

    #[test]
    fn source_observer_exports_exact_nonpure_contract_and_schema() {
        let build_id = "a".repeat(40);
        let document = catalog_document(&build_id).unwrap();
        let entry = &document["entries"][0];
        let contract = ObserveTruthSourceV1::contract();
        assert_eq!(entry["contract"], serde_json::to_value(&contract).unwrap());
        assert_eq!(
            entry["route"],
            serde_json::to_value(compiled_route(&build_id).unwrap()).unwrap()
        );
        pg_truth_source_owner_schema()
            .unwrap()
            .validate(&contract)
            .unwrap();
        assert!(!contract.effects.is_empty());
        assert!(catalog_document("development").is_err());
    }
}
