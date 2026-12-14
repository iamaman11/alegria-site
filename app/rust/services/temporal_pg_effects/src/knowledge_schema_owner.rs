//! PostgreSQL owner for local-policy operations. Add bindings in operations.rs.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use editorial_core::cms_content::CmsContentFailureV1;
use editorial_core::media_library::MediaLibraryFailureV1;
use editorial_core::site_design::DesignFailureV1;
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::owner_schema_json::typed_owner_schema;
use operation_protocol::{
    decode_unique_schema_json, Operation, OperationContract, OperationRef, OwnerInvocationV1,
    OwnerPayloadResultError, OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TrustedRouteCatalog,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use operations::{Request, REGISTRATIONS};
use postgres_store::{
    knowledge_schema_store::KnowledgeSchemaRun, truth_review_effect_v3::PG_OWNER_TASK_QUEUE_V1,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use uuid::Uuid;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Reader,
    Writer,
}

// Preserve the concrete domain failure through the existing invocation boundary.
#[derive(Debug)]
pub(crate) enum InvocationFailure {
    Storage(Failure),
    Content(CmsContentFailureV1),
    Design(DesignFailureV1),
    Media(MediaLibraryFailureV1),
}

impl From<Failure> for InvocationFailure {
    fn from(failure: Failure) -> Self {
        Self::Storage(failure)
    }
}

impl From<CmsContentFailureV1> for InvocationFailure {
    fn from(failure: CmsContentFailureV1) -> Self {
        Self::Content(failure)
    }
}

impl From<DesignFailureV1> for InvocationFailure {
    fn from(failure: DesignFailureV1) -> Self {
        Self::Design(failure)
    }
}

impl From<MediaLibraryFailureV1> for InvocationFailure {
    fn from(failure: MediaLibraryFailureV1) -> Self {
        Self::Media(failure)
    }
}

impl InvocationFailure {
    pub(crate) fn temporal_message(&self) -> String {
        match self {
            Self::Storage(failure) => failure.temporal_message(),
            Self::Content(failure) => failure.diagnostic_message(),
            Self::Design(failure) => failure.diagnostic_message(),
            Self::Media(failure) => failure.diagnostic_message(),
        }
    }
}

impl std::fmt::Display for InvocationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(failure) => std::fmt::Display::fmt(failure, formatter),
            Self::Content(failure) => formatter.write_str(&failure.diagnostic_message()),
            Self::Design(failure) => formatter.write_str(&failure.diagnostic_message()),
            Self::Media(failure) => formatter.write_str(&failure.diagnostic_message()),
        }
    }
}

impl std::error::Error for InvocationFailure {}

#[cfg(test)]
mod tests;
mod transactions;

struct Registration {
    contract: OperationContract,
    schema: fn() -> Result<PinnedOwnerOperationSchemaV3>,
    decode_input: fn(&[u8], &str) -> Result<Request, InvocationFailure>,
    access: Access,
    sql_function: &'static str,
}

fn schema_for<O: Operation>() -> Result<PinnedOwnerOperationSchemaV3>
where
    O::Input: schemars::JsonSchema,
    O::Output: schemars::JsonSchema,
    O::Failure: PgFailure,
{
    Ok(typed_owner_schema::<O>()?)
}

fn decode_input<O: Operation>(bytes: &[u8]) -> Result<O::Input, Failure> {
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    O::Input::deserialize(value).map_err(|_| Failure::WireInvalid)
}

// A handler always receives the input of its own operation. Its return type
// must match both the declared output and the domain failure.
struct Execution<'a> {
    owner: &'a KnowledgeSchemaOwner,
    invocation: &'a OwnerInvocationV1,
    pool: &'a PgPool,
    run: KnowledgeSchemaRun<'a>,
}

impl Execution<'_> {
    async fn read<O: Operation>(
        self,
        input: O::Input,
        handler: impl AsyncFnOnce(
            &PgPool,
            &O::Input,
            KnowledgeSchemaRun<'_>,
        ) -> Result<O::Output, O::Failure>,
    ) -> Result<OwnerResultV1, ActivityError>
    where
        O::Failure: PgFailure,
    {
        let output = handler(self.pool, &input, self.run)
            .await
            .map_err(PgFailure::activity)?;
        self.owner.result(self.invocation, &output)
    }

    // Writes and graph snapshot reads both need an execution key. The latter
    // use the reader role and only record the scoped graph receipt.
    async fn keyed<O: Operation>(
        self,
        input: O::Input,
        handler: impl AsyncFnOnce(
            &PgPool,
            &O::Input,
            KnowledgeSchemaRun<'_>,
            &str,
        ) -> Result<O::Output, O::Failure>,
    ) -> Result<OwnerResultV1, ActivityError>
    where
        O::Failure: PgFailure,
    {
        let output = handler(
            self.pool,
            &input,
            self.run,
            &self.invocation.checked_dispatch.execution_key,
        )
        .await
        .map_err(PgFailure::activity)?;
        self.owner.result(self.invocation, &output)
    }

    async fn transaction<O: Operation>(
        self,
        input: O::Input,
        handler: impl AsyncFnOnce(
            &KnowledgeSchemaOwner,
            &OwnerInvocationV1,
            &PgPool,
            KnowledgeSchemaRun<'_>,
            O::Input,
        ) -> Result<OwnerResultV1, ActivityError>,
    ) -> Result<OwnerResultV1, ActivityError> {
        handler(self.owner, self.invocation, self.pool, self.run, input).await
    }
}

macro_rules! knowledge_operations {
    ($($op:ident: $access:ident => $kind:ident($handler:path), $sql:literal;)*) => {
        pub(super) enum Request {
            $($op(<$op as Operation>::Input),)*
        }

        pub(super) static REGISTRATIONS: std::sync::LazyLock<Vec<Registration>> = std::sync::LazyLock::new(|| vec![
            $(Registration {
                contract: $op::contract(),
                schema: schema_for::<$op>,
                decode_input: |bytes, tenant| {
                    let input = decode_input::<$op>(bytes)?;
                    input.validate(tenant)?;
                    Ok(Request::$op(input))
                },
                access: Access::$access,
                sql_function: $sql,
            },)*
        ]);

        impl Request {
            pub(super) async fn execute(self, ctx: Execution<'_>) -> Result<OwnerResultV1, ActivityError> {
                match self {
                    $(Self::$op(input) => ctx.$kind::<$op>(input, $handler).await,)*
                }
            }
        }
    };
}

mod operations;

fn registration(operation: &OperationRef) -> Option<&'static Registration> {
    REGISTRATIONS
        .iter()
        .find(|entry| &entry.contract.reference == operation)
}

pub(crate) fn supports(operation: &OperationRef) -> bool {
    registration(operation).is_some()
}

fn functions(access: Access) -> Vec<&'static str> {
    let mut functions: Vec<_> = REGISTRATIONS
        .iter()
        .filter(|entry| entry.access == access)
        .map(|entry| entry.sql_function)
        .collect();
    if access == Access::Reader {
        functions
            .push("pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)");
    }
    functions
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Knowledge schema requires immutable build SHA"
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
    native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = REGISTRATIONS
        .iter()
        .map(|entry| {
            Ok(CatalogEntry {
                route: route(&entry.contract, build)?,
                owner_schema: (entry.schema)()?,
                native_effect_admission:
                    trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
                contract: entry.contract.clone(),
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

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    let entry = registration(&request.operation).ok_or(Failure::InvalidInput)?;
    if let Some(bytes) = request.single_input_payload(&entry.contract, b"{}")? {
        entry.decode(bytes, &request.scope.tenant_id)?;
    }
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) struct Prepared<'a> {
    bytes: &'a [u8],
    request: Request,
    access: Access,
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<Prepared<'_>, InvocationFailure> {
    let checked = &invocation.checked_dispatch;
    let entry = registration(&checked.operation).ok_or(Failure::InvalidInput)?;
    let bound = invocation
        .single_bound_input(&entry.contract, b"{}")
        .map_err(|_| Failure::AdmissionDenied)?;
    let bytes = bound.artifact.payload.as_slice();
    Ok(Prepared {
        bytes,
        request: entry.decode(bytes, &checked.scope.tenant_id)?,
        access: entry.access,
    })
}

pub(crate) struct KnowledgeSchemaOwner {
    history_writer: PgPool,
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl KnowledgeSchemaOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let writer = super::function_role::connect_role_group(
            effect_pool,
            "PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE",
            &functions(Access::Writer),
        )
        .await?;
        let reader = super::function_role::connect_role_group(
            effect_pool,
            "PG_KNOWLEDGE_READER_DATABASE_URL_FILE",
            &functions(Access::Reader),
        )
        .await?;
        if writer.is_none() && reader.is_none() {
            return Ok(None);
        }
        if let (Some(writer), Some(reader)) = (&writer, &reader) {
            let w: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(writer)
                .await?;
            let r: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(reader)
                .await?;
            ensure!(
                w != r,
                "Knowledge schema reader and writer require separate LOGINs"
            );
        }
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Knowledge schema requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        for entry in REGISTRATIONS.iter() {
            let contract = &entry.contract;
            ensure!(
                bundle.routes.catalog().contract(&contract.reference) == Some(contract)
                    && bundle.routes.trusted_snapshot_for([&contract.reference])?
                        == vec![route(contract, &build)?]
                    && bundle.native_start_mode(&contract.reference)
                        == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
                "Knowledge schema route differs from compiled owner"
            );
            bundle.verify_caller_schema(&contract.reference, &(entry.schema)()?)?;
        }
        Ok(Some(Self {
            history_writer: effect_pool.clone(),
            writer,
            reader,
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
        let proof =
            super::attest_pg_owner(ctx, &self.client, &self.namespace, invocation, &self.routes)
                .await
                .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let Prepared {
            bytes,
            request,
            access,
        } = prepare_invocation(invocation)
            .map_err(|failure| super::activity_terminal(&failure.temporal_message()))?;
        let checked = &invocation.checked_dispatch;
        let run = KnowledgeSchemaRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            instance: checked.instance.as_str(),
            parent_run: &invocation.parent.run_id,
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
            tenant_id: &checked.scope.tenant_id,
        };
        let pool = match access {
            Access::Reader => &self.reader,
            Access::Writer => &self.writer,
        }
        .as_ref()
        .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
        super::record_pg_produced_inputs(&self.history_writer, invocation, &proof)
            .await
            .map_err(|failure| {
                use postgres_store::produced_input::ProducedInputFailure as ProofFailure;
                activity_failure(match failure {
                    ProofFailure::Denied => Failure::AdmissionDenied,
                    ProofFailure::GovernancePending => Failure::GovernancePending,
                    ProofFailure::EvidenceInvalid => Failure::ReceiptInvalid,
                    ProofFailure::DatabaseUnavailable => Failure::PersistenceUnavailable,
                })
            })?;
        request
            .execute(Execution {
                owner: self,
                invocation,
                pool,
                run,
            })
            .await
    }

    fn result<T: Serialize>(
        &self,
        invocation: &OwnerInvocationV1,
        output: &T,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let payload = serde_json::to_vec(output).map_err(|_| terminal(Failure::WireInvalid))?;
        OwnerResultV1::from_single_payload(
            checked,
            &self.routes,
            payload,
            "pg.knowledge_schema.v1",
            None,
        )
        .map_err(|error| {
            terminal(match error {
                OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                OwnerPayloadResultError::Integrity(_) => Failure::ReceiptInvalid,
            })
        })
    }
}

trait PgFailure: schemars::JsonSchema + operation_protocol::OwnerFailureSchema {
    fn activity(self) -> ActivityError;
}

fn diagnostic_failure(message: String, retryable: bool) -> ActivityError {
    if retryable {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(message)))
    } else {
        super::activity_terminal(&message)
    }
}

impl PgFailure for MediaLibraryFailureV1 {
    fn activity(self) -> ActivityError {
        diagnostic_failure(self.diagnostic_message(), self.retryable())
    }
}

impl PgFailure for DesignFailureV1 {
    fn activity(self) -> ActivityError {
        diagnostic_failure(self.diagnostic_message(), self.retryable())
    }
}

impl PgFailure for CmsContentFailureV1 {
    fn activity(self) -> ActivityError {
        eprintln!("CMS_CONTENT_FAILURE={self}");
        diagnostic_failure(self.diagnostic_message(), self.retryable())
    }
}

impl PgFailure for Failure {
    fn activity(self) -> ActivityError {
        activity_failure(self)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.temporal_message())
}

fn activity_failure(failure: Failure) -> ActivityError {
    eprintln!("KNOWLEDGE_PG_OWNER_FAILURE={failure}");
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.temporal_message(),
        )))
    } else {
        terminal(failure)
    }
}
