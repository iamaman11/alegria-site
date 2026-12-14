//! Native PG owner for two independent scoped observations. One protected
//! read-only LOGIN, existing command/Activity queues and exact History proof.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, ArtifactSchema, Operation, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerPayloadResultError, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use planning_contracts::site_state::{ReadSiteState, SiteStateRequestV1};
use postgres_store::{
    scoped_observation::{query_knowledge_evidence, read_site_state, ObservationRun},
    truth_review_effect_v3::{assert_unprivileged_pg_effect_role, PG_OWNER_TASK_QUEUE_V1},
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::observation_contract::{
    KnowledgeEvidenceQueryV1, ObservationFailureV1 as Failure, QueryKnowledgeEvidence,
};
use uuid::Uuid;

const SITE_ID: &str = "site.state.read";
const KNOWLEDGE_ID: &str = "knowledge.evidence.query";

pub(crate) fn supports(operation: &OperationRef) -> bool {
    operation.revision == 1 && matches!(operation.id.as_str(), SITE_ID | KNOWLEDGE_ID)
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    if !supports(operation) {
        return Err(Failure::InvalidInput);
    }
    Ok(if operation.id.as_str() == SITE_ID {
        ReadSiteState::contract()
    } else {
        QueryKnowledgeEvidence::contract()
    })
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Observation requires immutable build SHA"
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

fn schema(operation: &OperationRef) -> Result<PinnedOwnerOperationSchemaV3> {
    ensure!(supports(operation), "Unknown observation operation");
    let failure = descriptor::<Failure>(
        &ArtifactSchema {
            id: "observation.failure".into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?;
    Ok(if operation.id.as_str() == SITE_ID {
        owner_schema::<ReadSiteState>(failure)?
    } else {
        owner_schema::<QueryKnowledgeEvidence>(failure)?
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
    native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

fn contracts() -> [OperationContract; 2] {
    [
        ReadSiteState::contract(),
        QueryKnowledgeEvidence::contract(),
    ]
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = contracts()
        .into_iter()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schema(&contract.reference)?,
                native_effect_admission:
                    trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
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

pub(crate) enum Request {
    Site(SiteStateRequestV1),
    Knowledge(KnowledgeEvidenceQueryV1),
}

fn decode(operation: &OperationRef, bytes: &[u8], tenant: &str) -> Result<Request, Failure> {
    if !supports(operation) || bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    if operation.id.as_str() == SITE_ID {
        let request = SiteStateRequestV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Site(request))
    } else {
        let request =
            KnowledgeEvidenceQueryV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
        request.validate(tenant)?;
        Ok(Request::Knowledge(request))
    }
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    let contract = contract_for(&request.operation)?;
    if let Some(bytes) = request.single_input_payload(&contract, b"{}")? {
        decode(&request.operation, bytes, &request.scope.tenant_id)?;
    }
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], Request), Failure> {
    let checked = &invocation.checked_dispatch;
    let contract = contract_for(&checked.operation)?;
    let bound = invocation
        .single_bound_input(&contract, b"{}")
        .map_err(|_| Failure::ReadDenied)?;
    let bytes = bound.artifact.payload.as_slice();
    Ok((
        bytes,
        decode(&checked.operation, bytes, &checked.scope.tenant_id)?,
    ))
}

pub(crate) struct ObservationOwner {
    history_writer: PgPool,
    pool: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl ObservationOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "Scoped observation reader DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Scoped observation reader DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("Observation database unavailable"))?;
        assert_unprivileged_pg_effect_role(&pool).await?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(login != effect_login, "Observation requires separate LOGIN");
        let rights: bool = sqlx::query_scalar(
            "SELECT has_function_privilege(current_user,
                 'pipeline.read_site_state_for_run_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND has_function_privilege(current_user,
                 'pipeline.read_knowledge_evidence_for_run_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                 WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                   AND c.relkind IN ('r','p','v','m','f')
                   AND has_any_column_privilege(current_user,c.oid,'SELECT'))
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_proc p
                 JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
                 WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                   AND p.prosecdef
                   AND has_function_privilege(current_user,p.oid,'EXECUTE')
                   AND p.oid NOT IN (
                     'pipeline.current_session_tenant_v1()'::regprocedure,
                     'pipeline.read_site_state_for_run_v1(uuid,text,text,text,text,text,bytea,bytea)'::regprocedure,
                     'pipeline.read_knowledge_evidence_for_run_v1(uuid,text,text,text,text,text,bytea,bytea)'::regprocedure))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(
            rights,
            "Observation reader requires exact function-only capability"
        );
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Observation requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        for contract in contracts() {
            ensure!(
                bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                    && bundle.routes.trusted_snapshot_for([&contract.reference])?
                        == vec![route(&contract, &build)?]
                    && bundle.native_start_mode(&contract.reference)
                        == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
                "Observation route differs from compiled owner"
            );
            bundle.verify_caller_schema(&contract.reference, &schema(&contract.reference)?)?;
        }
        Ok(Some(Self {
            history_writer: effect_pool.clone(),
            pool,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn read(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let proof =
            super::attest_pg_owner(ctx, &self.client, &self.namespace, invocation, &self.routes)
                .await
                .map_err(|_| terminal(Failure::ReadDenied))?;
        let (bytes, request) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = ObservationRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            instance: checked.instance.as_str(),
            parent_run: &invocation.parent.run_id,
            plan_hash: checked.plan_hash.as_str(),
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
        };
        super::record_pg_produced_inputs(&self.history_writer, invocation, &proof)
            .await
            .map_err(|failure| {
                use postgres_store::produced_input::ProducedInputFailure as ProofFailure;
                activity_failure(match failure {
                    ProofFailure::Denied => Failure::ReadDenied,
                    ProofFailure::GovernancePending => Failure::GovernancePending,
                    ProofFailure::EvidenceInvalid => Failure::EvidenceInvalid,
                    ProofFailure::DatabaseUnavailable => Failure::DatabaseUnavailable,
                })
            })?;
        let (payload, observed_at) = match request {
            Request::Site(input) => {
                let output = read_site_state(&self.pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                (serde_json::to_vec(&output), output.observed_at)
            }
            Request::Knowledge(input) => {
                let output = query_knowledge_evidence(&self.pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                (serde_json::to_vec(&output), output.observed_at)
            }
        };
        let payload = payload.map_err(|_| terminal(Failure::WireInvalid))?;
        OwnerResultV1::from_single_payload(
            checked,
            &self.routes,
            payload,
            "pg.scoped_observation.read_v1",
            Some(&observed_at),
        )
        .map_err(|error| {
            terminal(match error {
                OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                OwnerPayloadResultError::Integrity(_) => Failure::EvidenceInvalid,
            })
        })
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn activity_failure(failure: Failure) -> ActivityError {
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.temporal_message(),
        )))
    } else {
        terminal(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_observation_failures_use_the_canonical_temporal_envelope() {
        use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
        for (failure, code) in [
            (Failure::InvalidInput, "observation.invalid_input"),
            (Failure::WireInvalid, "observation.wire_invalid"),
            (Failure::ReadDenied, "observation.read_denied"),
            (Failure::NotFound, "observation.not_found"),
            (Failure::GovernancePending, "observation.governance_pending"),
            (
                Failure::DatabaseUnavailable,
                "observation.database_unavailable",
            ),
            (Failure::EvidenceInvalid, "observation.evidence_invalid"),
            (Failure::ResultTooLarge, "observation.result_too_large"),
            (
                Failure::OwnerNotInstalled,
                "observation.owner_not_installed",
            ),
        ] {
            assert_eq!(failure.to_string(), code);
            let diagnostic =
                OwnerFailureDiagnosticV1::from_temporal_message(&failure.temporal_message())
                    .unwrap();
            assert_eq!(diagnostic.code, code);
            assert_eq!(diagnostic.item_index, None);
        }
    }

    #[test]
    fn deferred_input_preflight_uses_the_installed_contract() {
        use operation_protocol::{
            operation_dag_parent_workflow_id_v2, PlanHash, RunScope, TemporalExecutionIdentityV4,
            OWNER_VALIDATION_SCHEMA_REVISION_V1,
        };
        for contract in contracts() {
            let scope = RunScope {
                tenant_id: "tenant".into(),
                run_id: "fixture-run".into(),
            };
            let mut request = OwnerValidationRequestV1 {
                schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
                parent: TemporalExecutionIdentityV4 {
                    workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                    run_id: "fixture-parent".into(),
                },
                plan_hash: PlanHash("fixture-plan".into()),
                scope,
                instance: "consumer".into(),
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
                input_schemas: contract.inputs.clone(),
                external_inputs: std::collections::BTreeMap::new(),
                produced_input_ports: contract.inputs.keys().cloned().collect(),
            };
            assert!(validate_preflight(&request).is_ok());
            request.produced_input_ports.clear();
            assert!(validate_preflight(&request).is_err());
        }
    }

    #[test]
    fn exact_contract_schemas_and_scoped_decode() {
        let catalog = catalog_document(&"a".repeat(40)).unwrap();
        for contract in contracts() {
            schema(&contract.reference)
                .unwrap()
                .validate(&contract)
                .unwrap();
            assert!(catalog.contains(contract.reference.id.as_str()));
            assert!(decode(&contract.reference, br#"{"scope":{},"scope":{}}"#, "tenant").is_err());
            assert!(decode(
                &contract.reference,
                br#"{"scope":{"tenant_id":"foreign","context_key":"context"},"page":{"limit":0}}"#,
                "tenant"
            )
            .is_err());
        }
        assert!(catalog_document("dev").is_err());
    }
}
