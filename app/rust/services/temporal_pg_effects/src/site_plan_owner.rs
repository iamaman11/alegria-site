//! Independent native site plan commit on the existing PostgreSQL owner queue.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, ArtifactSchema, Operation,
    OperationContract, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use planning_contracts::{
    operation_owner_schema_json::{decode_site_plan_changes, encode_site_plan_receipt},
    reconcile::prepare_site_plan_write,
    CommitSitePlan, SiteChangesV1, SitePlanCommitFailureV1 as Failure,
};
use postgres_store::{
    site_plan_commit::commit_site_plan_typed,
    truth_review_effect_v3::{PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1},
};
use serde::Serialize;
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use uuid::Uuid;

pub(crate) const OPERATION_ID: &str = "planning.site_plan.commit";

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Site plan requires immutable build SHA"
    );
    let contract = CommitSitePlan::contract();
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
    Ok(owner_schema::<CommitSitePlan>(descriptor::<Failure>(
        &ArtifactSchema {
            id: "planning.site_plan_commit_failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)?)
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
    native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1,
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
            contract: CommitSitePlan::contract(),
            route: route(build)?,
            parameter_schema: ParameterSchema {
                kind: "object",
                additional_properties: false,
            },
            owner_schema: schema()?,
            native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
        }],
    })?)
}

fn decode(bytes: &[u8]) -> Result<SiteChangesV1, Failure> {
    let changes = decode_site_plan_changes(bytes)?;
    prepare_site_plan_write(&changes, &changes.source.current)?;
    Ok(changes)
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    if let Some(bytes) = request.single_input_payload(&CommitSitePlan::contract(), b"{}")? {
        decode(bytes)?;
    }
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], SiteChangesV1), Failure> {
    let bound = invocation
        .single_bound_input(&CommitSitePlan::contract(), b"{}")
        .map_err(|_| Failure::ScopeDenied)?;
    let bytes = bound.artifact.payload.as_slice();
    Ok((bytes, decode(bytes)?))
}

pub(crate) struct SitePlanOwner {
    history_writer: PgPool,
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl SitePlanOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "Site plan writer DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Site plan writer DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("Site plan database unavailable"))?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(login != effect_login, "Site plan requires separate LOGIN");
        // This is a separate canonical site writer, not the read-only
        // Truth Activity role. Reject any unrelated mutation authority.
        let rights: bool = sqlx::query_scalar(
            "SELECT current_user=session_user
             AND EXISTS (SELECT 1 FROM pg_roles WHERE rolname=current_user AND rolcanlogin
                 AND NOT (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls))
             AND NOT EXISTS (SELECT 1 FROM pg_roles r WHERE r.rolname<>current_user
                 AND pg_has_role(current_user,r.oid,'SET'))
             AND has_function_privilege(current_user,
                 'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)','EXECUTE')
             AND has_function_privilege(current_user,
                 'pipeline.finish_site_plan_commit_v1(uuid,bytea,integer,integer,integer,text[])','EXECUTE')
             AND has_function_privilege(current_user,
                 'pipeline.site_plan_snapshot_rows_v1(text)','EXECUTE')
             AND NOT has_column_privilege(current_user,'site.site_scopes','context_key','UPDATE')
             AND NOT has_column_privilege(current_user,'site.site_scopes','context_key','INSERT')
             AND has_table_privilege(current_user,'site.keyword_clusters','SELECT')
             AND has_table_privilege(current_user,'site.keyword_clusters','INSERT')
             AND NOT EXISTS (
                 SELECT 1 FROM pg_attribute a
                 WHERE a.attrelid='site.keyword_clusters'::regclass
                   AND a.attnum>0 AND NOT a.attisdropped
                   AND has_column_privilege(current_user,a.attrelid,a.attnum,'UPDATE')
                     IS DISTINCT FROM
                       (a.attname IN ('dominant_intent','reason_payload','reason_version','status','updated_at')))
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                 WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                   AND c.relkind IN ('r','p','v','m','f')
                   AND (
                     ((has_any_column_privilege(current_user,c.oid,'INSERT')
                       OR has_any_column_privilege(current_user,c.oid,'UPDATE'))
                      AND (n.nspname||'.'||c.relname) NOT IN (
                        'site.site_scopes','site.keyword_clusters','site.page_blueprints','site.page_nodes',
                        'site.link_recommendations','site.cannibalization_conflicts',
                        'site.navigation_trees','site.silo_groups','site.navigation_items',
                        'monitoring.seo_rebuild_dependencies','system.sync_outbox'))
                     OR (has_table_privilege(current_user,c.oid,'DELETE')
                         AND (n.nspname||'.'||c.relname)<>'site.navigation_items')
                     OR has_table_privilege(current_user,c.oid,'TRUNCATE')))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            rights,
            "Site plan writer requires separate restricted SQL capabilities"
        );
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Site plan requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        let contract = CommitSitePlan::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&build)?]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "Site plan route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &schema()?)?;
        Ok(Some(Self {
            history_writer: effect_pool.clone(),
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
            .map_err(|_| terminal(Failure::ScopeDenied))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::ScopeDenied));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::ScopeDenied))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::ScopeDenied))?,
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
        .map_err(|_| terminal(Failure::ScopeDenied))?;
        let (bytes, _changes) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        super::record_pg_produced_inputs(&self.history_writer, invocation, &proof)
            .await
            .map_err(|failure| {
                use postgres_store::produced_input::ProducedInputFailure as ProofFailure;
                match failure {
                    ProofFailure::Denied | ProofFailure::EvidenceInvalid => {
                        terminal(Failure::ScopeDenied)
                    }
                    ProofFailure::GovernancePending | ProofFailure::DatabaseUnavailable => {
                        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                            Failure::PersistenceUnavailable.to_string(),
                        )))
                    }
                }
            })?;
        let output = commit_site_plan_typed(
            &self.pool,
            Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(Failure::ScopeDenied))?,
            checked.instance.as_str(),
            &checked.scope.tenant_id,
            &invocation.parent.run_id,
            proof.parent_start_bytes(),
            bytes,
        )
        .await
        .map_err(|error| {
            let failure = error.failure();
            if error.retryable() {
                ActivityError::application(ApplicationFailure::new(std::io::Error::other(
                    failure.to_string(),
                )))
            } else {
                terminal(failure)
            }
        })?;
        let payload = encode_site_plan_receipt(&output).map_err(terminal)?;
        let receipt_bytes = serde_json::to_vec(&(
            "pg.site_plan.commit_v1",
            &checked.execution_key,
            &checked.plan_hash,
            &output.receipt_id,
            &output.changes_sha256,
            owner_content_hash(&payload),
        ))
        .map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        let contract = CommitSitePlan::contract();
        let port = PortId::from("receipt");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: "pg.site_plan.commit_v1".into(),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Site plan result")
            .map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_plan_schema_and_duplicate_field_rejection() {
        let contract = CommitSitePlan::contract();
        schema().unwrap().validate(&contract).unwrap();
        assert_eq!(contract.inputs.len(), 1);
        assert!(contract.inputs.contains_key(&PortId::from("changes")));
        assert!(contract.outputs.contains_key(&PortId::from("receipt")));
        let exported = catalog_document(&"a".repeat(40)).unwrap();
        let document: serde_json::Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(
            document["entries"][0]["native_effect_admission"],
            "local_policy_v1"
        );
        assert!(exported.contains(OPERATION_ID));
        assert!(decode(br#"{"source":{},"source":{}}"#).is_err());
        assert!(catalog_document("dev").is_err());
    }
}
