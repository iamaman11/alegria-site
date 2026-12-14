//! Independent CMS operations on the existing native PostgreSQL owner.
use std::{collections::BTreeMap, path::Path};

use anyhow::{ensure, Context, Result};
use editorial_core::cms_review_contracts::{
    CmsApprovedRevisionV1, CmsDecisionReceiptV1, CmsReviewFailureV1 as Failure, CmsReviewRequestV1,
    CommitCmsReviewDecision, RequestCmsReview, SelectCmsApprovedRevision,
};
use editorial_core::operation_owner_schema_json::{
    cms_review_owner_schemas, prepare_pg_cms_invocation, validate_pg_cms_request,
    PreparedCmsEffectV1,
};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, Operation, OperationContract,
    OperationRef, OwnerInvocationV1, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::{
    assert_unprivileged_pg_effect_role, PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1,
};
use serde::{de::DeserializeOwned, Serialize};
use sqlx::{types::Json, PgPool, Postgres, Transaction};
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use uuid::Uuid;

fn contracts() -> [OperationContract; 3] {
    [
        RequestCmsReview::contract(),
        CommitCmsReviewDecision::contract(),
        SelectCmsApprovedRevision::contract(),
    ]
}

fn contract(operation: &OperationRef) -> Option<OperationContract> {
    contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
}

pub(crate) fn supports(operation: &OperationRef) -> bool {
    contract(operation).is_some()
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    Ok(validate_pg_cms_request(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<PreparedCmsEffectV1, Failure> {
    prepare_pg_cms_invocation(invocation)
}

fn route(build: &str, contract: &OperationContract) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "CMS requires immutable build SHA"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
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
    let schemas = cms_review_owner_schemas()?;
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(build, &contract)?,
                owner_schema: schemas[&contract.reference].clone(),
                contract,
                parameter_schema: ParameterSchema {
                    kind: "object",
                    additional_properties: false,
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries,
    })?)
}

pub(crate) struct CmsReviewOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl CmsReviewOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_CMS_REVIEW_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "CMS review owner DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "CMS review DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("CMS review database unavailable"))?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(login != effect_login, "CMS review requires separate LOGIN");
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.execute_cms_effect_v1(uuid,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.record_cms_review_request_v1(text,text,text,jsonb,jsonb,jsonb,text)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.record_cms_review_decision_v1(text,text,text,text,jsonb,text)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.select_cms_approved_revision_v1(text,text,jsonb,jsonb)','EXECUTE')
             AND NOT has_function_privilege(current_user,
                 'pipeline.lock_cms_review_revision_v1(text,text,jsonb,jsonb)','EXECUTE')
             AND NOT EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                 WHERE (n.nspname,c.relname) IN (
                     ('pipeline','cms_review_receipts_v1'),('site','seo_hitl_tasks'),
                     ('site','cms_approval_decisions'))
                 AND has_any_column_privilege(current_user,c.oid,'SELECT'))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            rights,
            "CMS review requires restricted SQL function authority"
        );
        let build = std::env::var("WORKER_BUILD_ID")?;
        let catalog_path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("CMS review requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog_path))?;
        let schemas = cms_review_owner_schemas()?;
        let mut installed = 0;
        for contract in contracts() {
            if let Some(actual) = bundle.routes.catalog().contract(&contract.reference) {
                ensure!(
                    actual == &contract
                        && bundle.routes.trusted_snapshot_for([&contract.reference])?
                            == vec![route(&build, &contract)?],
                    "CMS installed route differs from compiled owner"
                );
                bundle.verify_caller_schema(&contract.reference, &schemas[&contract.reference])?;
                installed += 1;
            }
        }
        ensure!(installed > 0, "CMS review has no installed operation");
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
            .map_err(|_| terminal(Failure::AuthorityMissing))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::AuthorityMissing));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::AuthorityMissing))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::AuthorityMissing))?,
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
        .map_err(|_| terminal(Failure::AuthorityMissing))?;
        let prepared = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run =
            Uuid::parse_str(&checked.scope.run_id).map_err(|_| terminal(Failure::InvalidInput))?;
        let operation =
            contract(&checked.operation).ok_or_else(|| terminal(Failure::InvalidInput))?;
        let bytes = |name: &str| {
            invocation
                .bound_inputs
                .get(&PortId::from(name))
                .map(|bound| bound.artifact.payload.as_slice())
                .ok_or_else(|| terminal(Failure::InvalidInput))
        };
        let mut tx = self.pool.begin().await.map_err(sql_error)?;
        let sql = CmsSqlCall {
            run,
            parent_run: &invocation.parent.run_id,
            parent: proof.parent_start_bytes(),
            invocation,
        };
        let (port, payload) = match prepared {
            PreparedCmsEffectV1::Request { candidate, .. } => {
                let document_id =
                    editorial_core::cms_review_contracts::cms_document_id(&candidate.page_node_key);
                let output: CmsReviewRequestV1 = sql
                    .execute(
                        &mut tx,
                        bytes("revision")?,
                        Some(bytes("assessment")?),
                        Some(&candidate.revision_hash),
                        None,
                        Some(&document_id),
                    )
                    .await?;
                if output.candidate != candidate || output.request_key.len() != 64 {
                    return Err(terminal(Failure::ReceiptMismatch));
                }
                ("request", encode(&output)?)
            }
            PreparedCmsEffectV1::Commit(input) => {
                let output: CmsDecisionReceiptV1 = sql
                    .execute(
                        &mut tx,
                        bytes("decision")?,
                        None,
                        None,
                        Some(input.decision.decision.hitl_queue_state()),
                        None,
                    )
                    .await?;
                if output.checked != *input
                    || output.decision_key.trim().is_empty()
                    || output.decided_at.trim().is_empty()
                {
                    return Err(terminal(Failure::ReceiptMismatch));
                }
                ("receipt", encode(&output)?)
            }
            PreparedCmsEffectV1::Select(input) => {
                let output: CmsApprovedRevisionV1 = sql
                    .execute(
                        &mut tx,
                        bytes("revision")?,
                        Some(bytes("decision")?),
                        None,
                        None,
                        None,
                    )
                    .await?;
                if output.revision != input.revision || output.decision != input.decision {
                    return Err(terminal(Failure::ReceiptMismatch));
                }
                ("approved", encode(&output)?)
            }
        };
        let port = PortId::from(port);
        let receipt_bytes = encode(&(
            "pg.cms.review.v1",
            &checked.execution_key,
            &checked.plan_hash,
            owner_content_hash(&payload),
        ))?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: operation.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.cms.review.v1:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "CMS review result")
            .map_err(|_| terminal(Failure::PersistenceUnavailable))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptMismatch))?;
        tx.commit().await.map_err(sql_error)?;
        Ok(result)
    }
}

/// No untyped business result: SQLx decodes the exact output type. Both the
/// SQL receipt and the admitted BLAKE3 hashes are checked before COMMIT.
struct CmsSqlCall<'a> {
    run: Uuid,
    parent_run: &'a str,
    parent: &'a [u8],
    invocation: &'a OwnerInvocationV1,
}

impl CmsSqlCall<'_> {
    async fn execute<T: DeserializeOwned + Send + Unpin + 'static>(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        first: &[u8],
        second: Option<&[u8]>,
        revision_hash: Option<&str>,
        queue_state: Option<&str>,
        document_id: Option<&str>,
    ) -> Result<T, ActivityError> {
        let (Json(result), Json(expected), command): (
            Json<T>,
            Json<BTreeMap<String, String>>,
            String,
        ) = sqlx::query_as("SELECT * FROM pipeline.execute_cms_effect_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(self.run)
            .bind(self.parent_run)
            .bind(self.parent)
            .bind(first)
            .bind(second)
            .bind(revision_hash)
            .bind(queue_state)
            .bind(document_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(sql_error)?;
        let actual: BTreeMap<_, _> = self
            .invocation
            .bound_inputs
            .values()
            .map(|bound| {
                (
                    bound.artifact_id.as_str().to_owned(),
                    owner_content_hash(&bound.artifact.payload),
                )
            })
            .collect();
        if expected != actual || command != owner_content_hash(&self.invocation.command_bytes) {
            return Err(terminal(Failure::AuthorityMissing));
        }
        Ok(result)
    }
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, ActivityError> {
    serde_json::to_vec(value).map_err(|_| terminal(Failure::ReceiptMismatch))
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|error| error.code());
    if let Some(failure) = retryable_sql_failure(
        code.as_deref(),
        matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut),
    ) {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.temporal_message(),
        )))
    } else {
        terminal(Failure::AuthorityMissing)
    }
}

// SQL P0002 signals a missing required authority record or pending Start
// confirmation. Preserve the existing retry policy, but never report this
// as a database outage. Transaction contention and transport remain distinct.
fn retryable_sql_failure(code: Option<&str>, connection_error: bool) -> Option<Failure> {
    match code {
        Some("P0002") => Some(Failure::AuthorityMissing),
        Some("40001" | "40P01" | "55P03") => Some(Failure::PersistenceUnavailable),
        _ if connection_error => Some(Failure::PersistenceUnavailable),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_authority_is_not_a_persistence_outage() {
        assert_eq!(
            retryable_sql_failure(Some("P0002"), false),
            Some(Failure::AuthorityMissing)
        );
        for code in ["40001", "40P01", "55P03"] {
            assert_eq!(
                retryable_sql_failure(Some(code), false),
                Some(Failure::PersistenceUnavailable)
            );
        }
        assert_eq!(
            retryable_sql_failure(None, true),
            Some(Failure::PersistenceUnavailable)
        );
        assert_eq!(retryable_sql_failure(Some("AV001"), false), None);
    }

    #[test]
    fn exact_three_independent_cms_owner_routes() {
        let schemas = cms_review_owner_schemas().unwrap();
        let build = "a".repeat(40);
        let document = catalog_document(&build).unwrap();
        for contract in contracts() {
            assert!(supports(&contract.reference));
            schemas[&contract.reference].validate(&contract).unwrap();
            assert!(document.contains(contract.reference.id.as_str()));
            assert_eq!(
                route(&build, &contract).unwrap().task_queue,
                PG_OWNER_TASK_QUEUE_V1
            );
        }
        assert!(catalog_document("dev").is_err());
    }
}
