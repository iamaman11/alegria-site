//! Independent SERP snapshot writer on the existing native PG queue.
//! No provider transport, credentials or crawl effect is linked here.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use dataforseo_contracts::serp_target::SerpTarget;
use dataforseo_contracts::{
    decode_serp_original_request, decode_serp_persist_input, validate_serp_snapshot_discovery,
    DataForSeoGoogleOrganicSearchOutputV2, DataForSeoGoogleOrganicSearchV2, PersistSerpSnapshotV2,
    SerpPersistFailureV2 as Failure, SerpSnapshotV2, INPUT_PORT, OUTPUT_PORT,
};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, ArtifactBinding, ArtifactSchema,
    Operation, OperationContract, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
};
use serde::Serialize;
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use uuid::Uuid;

pub(crate) use dataforseo_contracts::SERP_PERSIST_OPERATION_ID as OPERATION_ID;

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "SERP persistence requires immutable build SHA"
    );
    let contract = PersistSerpSnapshotV2::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

fn schema() -> Result<PinnedOwnerOperationSchemaV3> {
    Ok(owner_schema::<PersistSerpSnapshotV2>(
        descriptor::<Failure>(
            &ArtifactSchema {
                id: "seo.serp_snapshot_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    )?)
}

#[derive(Serialize)]
struct ParameterSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
}

#[derive(Serialize)]
struct CatalogEntry {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    parameter_schema: ParameterSchema,
    owner_schema: PinnedOwnerOperationSchemaV3,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries: vec![CatalogEntry {
            contract: PersistSerpSnapshotV2::contract(),
            route: route(build)?,
            parameter_schema: ParameterSchema {
                kind: "object",
                additional_properties: false,
            },
            owner_schema: schema()?,
        }],
    })?)
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let contract = PersistSerpSnapshotV2::contract();
    ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "SERP persistence envelope denied"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("discovery"))
        .context("SERP discovery missing")?;
    decode_serp_persist_input(&input.payload)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], DataForSeoGoogleOrganicSearchOutputV2), Failure> {
    let contract = PersistSerpSnapshotV2::contract();
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("discovery");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::SourceDenied)?;
    if checked.operation != contract.reference
        || checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 1
        || !matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
        || bound.produced_evidence.is_some()
        || bound.artifact.scope != checked.scope
        || bound.artifact.schema != contract.inputs[&port]
    {
        return Err(Failure::SourceDenied);
    }
    let bytes = bound.artifact.payload.as_slice();
    Ok((bytes, decode_serp_persist_input(bytes)?))
}

#[derive(sqlx::FromRow)]
struct StoredSnapshot {
    snapshot_id: Uuid,
    source_run_id: Uuid,
    source_dispatch_key: String,
    source_admission_id: Uuid,
    query: String,
    provider_task_id: String,
    device: String,
    os: String,
    discovery_sha256: String,
    organic_result_count: i32,
}

#[derive(sqlx::FromRow)]
struct SourceReceipt {
    source_parent_id: String,
    source_parent_run: String,
    source_child_id: String,
    source_child_run: String,
    source_instance: String,
    parent_sha256: String,
    command_bytes: Vec<u8>,
    receipt_bytes: Vec<u8>,
    output_bytes: Vec<u8>,
    source_input_hash: String,
    provider_result_raw_bytes: Vec<u8>,
}

pub(crate) struct SerpSnapshotOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl SerpSnapshotOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_SERP_SNAPSHOT_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "SERP snapshot DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "SERP snapshot DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("SERP snapshot database unavailable"))?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(login != effect_login, "SERP writer requires separate LOGIN");
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.persist_serp_snapshot_v1(uuid,text,text,text,bytea,bytea)','EXECUTE')
             AND has_function_privilege(current_user,
                 'pipeline.read_serp_snapshot_source_v1(uuid)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.confirm_dataforseo_paid_owner_v2(uuid,bytea,text,text,bytea,bytea,bytea,bigint)','EXECUTE')
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                 WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                   AND c.relkind IN ('r','p','v','m','f')
                   AND (has_any_column_privilege(current_user,c.oid,'INSERT')
                     OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                     OR has_table_privilege(current_user,c.oid,'DELETE')
                     OR has_table_privilege(current_user,c.oid,'TRUNCATE')))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(rights, "SERP writer requires exact SQL capabilities only");
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("SERP writer requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        let contract = PersistSerpSnapshotV2::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&build)?],
            "SERP writer route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &schema()?)?;
        let source = DataForSeoGoogleOrganicSearchV2::contract();
        ensure!(
            bundle.routes.catalog().contract(&source.reference) == Some(&source),
            "SERP writer requires installed DataForSEO source contract"
        );
        Ok(Some(Self {
            pool,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(Failure::SourceDenied))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::SourceDenied));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::SourceDenied))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::SourceDenied))?,
        };
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &[],
        )
        .await
        .map_err(|_| terminal(Failure::SourceDenied))?;
        let (bytes, discovery) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run =
            Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(Failure::SourceDenied))?;

        // The SQL insert is uncommitted until both independent Histories and
        // all exact source bytes are corroborated. Any denial rolls back.
        let mut tx = self.pool.begin().await.map_err(sql_error)?;
        let stored: StoredSnapshot =
            sqlx::query_as("SELECT * FROM pipeline.persist_serp_snapshot_v1($1,$2,$3,$4,$5,$6)")
                .bind(run)
                .bind(checked.instance.as_str())
                .bind(&checked.scope.tenant_id)
                .bind(&invocation.parent.run_id)
                .bind(proof.parent_start_bytes())
                .bind(bytes)
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
        let source: SourceReceipt =
            sqlx::query_as("SELECT * FROM pipeline.read_serp_snapshot_source_v1($1)")
                .bind(stored.snapshot_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
        let parent = TemporalExecutionIdentityV4 {
            workflow_id: source.source_parent_id,
            run_id: source.source_parent_run,
        };
        let child = TemporalExecutionIdentityV4 {
            workflow_id: source.source_child_id,
            run_id: source.source_child_run,
        };
        let observed = temporal_owner_history::attest_completed_owner_v1(
            &self.client,
            &self.namespace,
            &parent,
            &child,
            &self.routes,
        )
        .await
        .map_err(|_| terminal(Failure::SourceDenied))?;
        let original = decode_serp_original_request(&source.command_bytes).map_err(terminal)?;
        validate_serp_snapshot_discovery(&discovery, &original).map_err(terminal)?;
        let observed_invocation = observed.invocation();
        let observed_dispatch = &observed_invocation.checked_dispatch;
        let observed_result = observed.result();
        let source_payload = observed_invocation
            .bound_inputs
            .get(&PortId::from(INPUT_PORT))
            .ok_or_else(|| terminal(Failure::SourceDenied))?;
        let output = observed_result
            .outputs
            .get(&PortId::from(OUTPUT_PORT))
            .ok_or_else(|| terminal(Failure::SourceDenied))?;
        let parent_sha: String =
            sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                .bind(observed.parent_start_bytes())
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
        // The paid ledger stores the canonical complete OwnerResult bytes,
        // as the existing stub ledger does. Its output is stored separately.
        let completed_receipt =
            serde_json::to_vec(observed_result).map_err(|_| terminal(Failure::SourceDenied))?;
        if observed_dispatch.operation != DataForSeoGoogleOrganicSearchV2::contract().reference
            || observed_dispatch.scope != original.scope
            || original.scope.tenant_id != checked.scope.tenant_id
            || original.scope.run_id != stored.source_run_id.to_string()
            || observed_dispatch.instance.as_str() != source.source_instance
            || observed_dispatch.execution_key != stored.source_dispatch_key
            || observed_dispatch.input_hash != source.source_input_hash
            || observed_invocation.command_bytes != source.command_bytes
            || source_payload.artifact.payload != source.command_bytes
            || output.payload != bytes
            || source.output_bytes != bytes
            || completed_receipt != source.receipt_bytes
            || parent_sha != source.parent_sha256
            || owner_content_hash(&source.provider_result_raw_bytes)
                != discovery.provider_response_hash
            || stored.query != original.keyword
            || stored.provider_task_id != discovery.provider_task_id
            || stored.device != original.target.device()
            || stored.os != original.target.os()
            || discovery.target != original.target
            || usize::try_from(stored.organic_result_count).ok()
                != Some(discovery.organic_results.len())
        {
            return Err(terminal(Failure::SourceDenied));
        }

        let target = SerpTarget::from_provider_values(&stored.device, &stored.os)
            .ok_or_else(|| terminal(Failure::SourceDenied))?;
        let snapshot = SerpSnapshotV2 {
            snapshot_id: stored.snapshot_id,
            target,
            source_run_id: stored.source_run_id,
            source_dispatch_key: stored.source_dispatch_key,
            source_admission_id: stored.source_admission_id,
            query: stored.query,
            provider_task_id: stored.provider_task_id,
            discovery_sha256: stored.discovery_sha256,
            organic_result_count: u32::try_from(stored.organic_result_count)
                .map_err(|_| terminal(Failure::SourceDenied))?,
        };
        let payload =
            serde_json::to_vec(&snapshot).map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        let contract = PersistSerpSnapshotV2::contract();
        let port = PortId::from("snapshot");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.serp_snapshot:{}", snapshot.snapshot_id),
                    payload: payload.clone(),
                },
            )]),
            receipt_bytes: payload,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "SERP snapshot receipt")
            .map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::SourceDenied))?;
        tx.commit().await.map_err(sql_error)?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    if matches!(error, sqlx::Error::RowNotFound)
        || error.as_database_error().is_some_and(|db| {
            db.code()
                .is_some_and(|code| code == "AV001" || code == "42501")
        })
    {
        terminal(Failure::SourceDenied)
    } else {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            Failure::PersistenceUnavailable.temporal_message(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_exact_single_effect_and_typed_ports() {
        let contract = PersistSerpSnapshotV2::contract();
        schema().unwrap().validate(&contract).unwrap();
        assert_eq!(contract.inputs.len(), 1);
        assert!(contract.inputs.contains_key(&PortId::from("discovery")));
        assert!(contract.outputs.contains_key(&PortId::from("snapshot")));
        assert_eq!(contract.effects.len(), 1);
        assert!(catalog_document(&"a".repeat(40))
            .unwrap()
            .contains(OPERATION_ID));
        assert!(catalog_document("dev").is_err());
    }
}
