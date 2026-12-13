//! Native raw source registration. No HTTP, DNS, provider or sibling
//! business owner. Verify the prior capture before the canonical PG insert.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    decode_unique_schema_json, enforce_json_budget, operation_dag_parent_workflow_id_v2,
    owner_child_workflow_id_v2, owner_content_hash, AdmittedArtifactV1, ArtifactBinding,
    ArtifactSchema, Operation, OperationRef, OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3,
    OwnerInvocationV1, OwnerOperationSchemaV3, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1, OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use postgres_store::{
    raw_snapshot_write::{
        insert_raw_snapshot_in_tx, RawPdfArchiveRef, RawSectionWrite, RawSnapshotBody,
        RawSnapshotTime, RawSnapshotWrite,
    },
    truth_review_effect_v3::{PG_EFFECT_TASK_QUEUE, PG_OWNER_TASK_QUEUE_V1},
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::{Deserialize, Serialize};
use source_html::raw_source_registration::prepare_raw_source_registration_v1;
use source_pdf::registration::prepare_raw_pdf_registration_v1;
use source_section_contracts::raw_source_registration::{
    RawSourceCaptureV1, RawSourceRecordV1, RawSourceRegistrationFailureV1 as Failure,
    RegisterRawSourceV1,
};
use sqlx::{PgPool, Postgres, Transaction};
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use uuid::Uuid;
use web_fetch_contracts::operation_owner_schema_json::{
    decode_web_request, select_web_capture_v1, SelectedWebCaptureV1,
};

pub(crate) use source_section_contracts::raw_source_registration::RAW_SOURCE_REGISTER_ID as OPERATION_ID;

enum RegisteredArchive {
    Html(web_capture_archive::VerifiedArchivedPageV1),
    Pdf(web_capture_archive::VerifiedArchivedPdfV1),
}

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Raw source owner requires an immutable build SHA"
    );
    let contract = RegisterRawSourceV1::contract();
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

fn descriptor<T: JsonSchema>(
    schema: &ArtifactSchema,
    output: bool,
) -> Result<OwnerDtoDescriptorV3> {
    let generator = SchemaSettings::draft2020_12();
    let generator = if output {
        generator.for_serialize()
    } else {
        generator.for_deserialize()
    };
    Ok(OwnerDtoDescriptorV3 {
        schema_id: schema.id.clone(),
        revision: schema.revision,
        format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
        descriptor_bytes: serde_json::to_vec(
            &generator.into_generator().into_root_schema_for::<T>(),
        )?,
    })
}

fn schema() -> Result<PinnedOwnerOperationSchemaV3> {
    let contract = RegisterRawSourceV1::contract();
    let source = PortId::from("source");
    let record = PortId::from("record");
    Ok(OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([(
            source.clone(),
            descriptor::<RawSourceCaptureV1>(&contract.inputs[&source], false)?,
        )]),
        outputs: BTreeMap::from([(
            record.clone(),
            descriptor::<RawSourceRecordV1>(&contract.outputs[&record], true)?,
        )]),
        failure: descriptor::<Failure>(
            &ArtifactSchema {
                id: "evidence.raw_source_registration_failure".into(),
                revision: 1,
            },
            true,
        )?,
    }
    .seal(&contract)?)
}

pub(crate) fn catalog_document(build: &str) -> Result<serde_json::Value> {
    Ok(serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": RegisterRawSourceV1::contract(),
            "route": route(build)?,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": schema()?,
        }],
    }))
}

fn decode(bytes: &[u8]) -> Result<RawSourceCaptureV1, Failure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::InvalidInput)?;
    let input: RawSourceCaptureV1 =
        serde_json::from_value(value).map_err(|_| Failure::InvalidInput)?;
    let url = url::Url::parse(&input.source_url).map_err(|_| Failure::InvalidInput)?;
    if !input.is_well_formed()
        || url.scheme() != "https"
        || url.domain().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(Failure::InvalidInput);
    }
    Ok(input)
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    request.validate_shape()?;
    let contract = RegisterRawSourceV1::contract();
    ensure!(
        request.operation == contract.reference
            && request.owner == contract.owner
            && request.contract_hash == contract.fingerprint()?
            && request.input_schemas == contract.inputs
            && request.command_bytes == b"{}"
            && request.produced_input_ports.is_empty()
            && request.external_inputs.len() == 1,
        "Raw source registration envelope denied"
    );
    let input = request
        .external_inputs
        .get(&PortId::from("source"))
        .context("Raw source input missing")?;
    decode(&input.payload)?;
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], RawSourceCaptureV1), Failure> {
    let contract = RegisterRawSourceV1::contract();
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("source");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidEnvelope)?;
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
        return Err(Failure::InvalidEnvelope);
    }
    let bytes = bound.artifact.payload.as_slice();
    Ok((bytes, decode(bytes)?))
}

#[derive(sqlx::FromRow)]
struct CaptureRow {
    capture_operation: String,
    capture_run_id: Uuid,
    capture_parent_run: String,
    capture_child_run: String,
    capture_instance: String,
    capture_result: Vec<u8>,
    capture_sha256: String,
    capture_parent_sha256: String,
    capture_source_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebReceipt {
    dispatch_execution_key: String,
    operation: OperationRef,
    result_sha256: String,
    result_content_hash: String,
}

#[derive(Serialize)]
struct SourceObservation<'a> {
    capture_dispatch_key: &'a str,
    capture_sha256: &'a str,
    registration_dispatch_key: &'a str,
    capture_run_id: Uuid,
    capture_parent_run: &'a str,
    capture_child_run: &'a str,
    source_url: &'a str,
    final_url: &'a str,
    redirect_chain: &'a [String],
}

#[derive(Serialize)]
struct RawContent<'a> {
    extractor: &'static str,
    content_hash: &'a str,
    section_count: usize,
}

#[derive(Serialize)]
struct RegistrationReceipt<'a> {
    receipt_id: Uuid,
    dispatch_execution_key: &'a str,
    record_payload_hash: String,
}

type Recorded = (Uuid, i64, Vec<i64>, String);

pub(crate) struct RawSourceOwner {
    pool: PgPool,
    client: Client,
    namespace: String,
    archive_root: PathBuf,
    routes: TrustedRouteCatalog,
}

impl RawSourceOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let Some(path) = std::env::var_os("PG_RAW_SOURCE_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        let bytes = super::operator_dag_governance::read_private_operator_file(
            Path::new(&path),
            "Raw source registration DSN",
        )?;
        let url = String::from_utf8(bytes)?;
        let url = url.trim_end_matches(['\r', '\n']);
        ensure!(
            !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
            "Raw source registration DSN malformed"
        );
        let pool = PgPool::connect(url)
            .await
            .map_err(|_| anyhow::anyhow!("Raw source registration database unavailable"))?;
        let login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&pool)
            .await?;
        let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(effect_pool)
            .await?;
        ensure!(
            login != effect_login,
            "Raw source writer requires separate LOGIN"
        );
        // Only canonical raw INSERT plus its two sequences are permitted.
        // No other write authority or ability to issue a Web capture.
        let rights: bool = sqlx::query_scalar(
            "SELECT current_user=session_user
                AND EXISTS (SELECT 1 FROM pg_catalog.pg_roles r
                    WHERE r.rolname=session_user AND r.rolcanlogin
                      AND NOT (r.rolsuper OR r.rolbypassrls OR r.rolcreaterole
                          OR r.rolcreatedb OR r.rolreplication)
                      AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members m
                          WHERE m.member=r.oid))
                AND has_function_privilege(current_user,
                    'pipeline.read_raw_source_capture_v1(uuid,text,text,text,bytea,bytea)','EXECUTE')
                AND has_function_privilege(current_user,
                    'pipeline.record_raw_source_registration_v1(uuid,text,text,text,text,text,bytea,bytea,bigint)','EXECUTE')
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                    WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                      AND c.relkind IN ('r','p','v','m','f')
                      AND (has_any_column_privilege(current_user,c.oid,'UPDATE')
                        OR has_table_privilege(current_user,c.oid,'DELETE')
                        OR has_table_privilege(current_user,c.oid,'TRUNCATE')
                        OR (has_any_column_privilege(current_user,c.oid,'INSERT')
                          AND (n.nspname,c.relname) NOT IN (('raw','pages'),('raw','sections')))))
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
                    JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                    WHERE c.relkind='S' AND n.nspname !~ '^pg_'
                      AND (has_sequence_privilege(current_user,c.oid,'UPDATE')
                        OR (has_sequence_privilege(current_user,c.oid,'USAGE')
                          AND (n.nspname,c.relname) NOT IN
                            (('raw','pages_id_seq'),('raw','sections_id_seq')))))
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_namespace n
                    WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
                      AND has_schema_privilege(current_user,n.oid,'CREATE'))",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(rights, "Raw source registration writer privileges denied");
        let archive_root = PathBuf::from(
            std::env::var_os("PG_RAW_SOURCE_ARCHIVE_ROOT")
                .context("Raw source registration archive root is not configured")?,
        );
        web_capture_archive::check_archive_root(&archive_root)?;
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Raw source registration requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        let contract = RegisterRawSourceV1::contract();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&build)?],
            "Raw source registration route differs from compiled owner"
        );
        bundle.verify_caller_schema(&contract.reference, &schema()?)?;
        Ok(Some(Self {
            pool,
            client,
            namespace: namespace.into(),
            archive_root,
            routes: bundle.routes,
        }))
    }

    async fn capture(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        row: &CaptureRow,
        input: &RawSourceCaptureV1,
        tenant: &str,
    ) -> Result<SelectedWebCaptureV1, ActivityError> {
        let parent = TemporalExecutionIdentityV4 {
            workflow_id: operation_dag_parent_workflow_id_v2(&row.capture_run_id.to_string()),
            run_id: row.capture_parent_run.clone(),
        };
        let child = TemporalExecutionIdentityV4 {
            workflow_id: owner_child_workflow_id_v2(&input.capture_dispatch_key),
            run_id: row.capture_child_run.clone(),
        };
        let observed = temporal_owner_history::attest_completed_owner_v1(
            &self.client,
            &self.namespace,
            &parent,
            &child,
            &self.routes,
        )
        .await
        .map_err(|_| terminal(Failure::HistoryUnverified))?;
        let invocation = observed.invocation();
        let checked = &invocation.checked_dispatch;
        let result = observed.result();
        if checked.operation.id.as_str() != row.capture_operation
            || checked.operation.revision != 1
            || checked.scope.tenant_id != tenant
            || checked.scope.run_id != row.capture_run_id.to_string()
            || checked.instance.as_str() != row.capture_instance
            || checked.execution_key != input.capture_dispatch_key
            || invocation.bound_inputs.len() != 1
            || result.outputs.len() != 1
        {
            return Err(terminal(Failure::CaptureMismatch));
        }
        let source = invocation
            .bound_inputs
            .values()
            .next()
            .ok_or_else(|| terminal(Failure::CaptureMismatch))?;
        let output = result
            .outputs
            .values()
            .next()
            .ok_or_else(|| terminal(Failure::CaptureMismatch))?;
        let (parent_sha, source_sha, result_sha): (String, String, String) = sqlx::query_as(
            "SELECT encode(public.digest($1::bytea,'sha256'),'hex'),
                    encode(public.digest($2::bytea,'sha256'),'hex'),
                    encode(public.digest($3::bytea,'sha256'),'hex')",
        )
        .bind(observed.parent_start_bytes())
        .bind(&source.artifact.payload)
        .bind(&output.payload)
        .fetch_one(&mut **tx)
        .await
        .map_err(sql_error)?;
        let receipt: WebReceipt = serde_json::from_slice(&result.receipt_bytes)
            .map_err(|_| terminal(Failure::CaptureMismatch))?;
        if parent_sha != row.capture_parent_sha256
            || source_sha != row.capture_source_sha256
            || result_sha != row.capture_sha256
            || output.payload != row.capture_result
            || receipt.operation != checked.operation
            || receipt.dispatch_execution_key != input.capture_dispatch_key
            || receipt.result_sha256 != row.capture_sha256
            || receipt.result_content_hash != owner_content_hash(&row.capture_result)
        {
            return Err(terminal(Failure::CaptureMismatch));
        }
        let request =
            decode_web_request(&checked.operation, &source.artifact.payload, &checked.scope)
                .map_err(|_| terminal(Failure::CaptureMismatch))?;
        select_web_capture_v1(
            &request,
            &row.capture_result,
            tenant,
            &input.source_url,
            &input.content_hash,
        )
        .map_err(|_| terminal(Failure::CaptureMismatch))
    }

    pub(crate) async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != PG_EFFECT_TASK_QUEUE
        {
            return Err(terminal(Failure::HistoryUnverified));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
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
        .map_err(|_| terminal(Failure::HistoryUnverified))?;
        let (source, input) = prepare_invocation(invocation).map_err(terminal)?;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal(Failure::InvalidEnvelope))?;
        let tenant = &checked.scope.tenant_id;
        let record = |page: Option<i64>| {
            sqlx::query_as::<_, Recorded>(
                "SELECT * FROM pipeline.record_raw_source_registration_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(run)
            .bind(checked.instance.as_str())
            .bind(tenant)
            .bind(&invocation.parent.run_id)
            .bind(&execution.run_id)
            .bind(&checked.execution_key)
            .bind(proof.parent_start_bytes())
            .bind(source)
            .bind(page)
        };
        let mut tx = self.pool.begin().await.map_err(sql_error)?;
        let recorded = if let Some(recorded) = record(None)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_error)?
        {
            recorded
        } else {
            let row: CaptureRow = sqlx::query_as(
                "SELECT * FROM pipeline.read_raw_source_capture_v1($1,$2,$3,$4,$5,$6)",
            )
            .bind(run)
            .bind(checked.instance.as_str())
            .bind(tenant)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(source)
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_error)?;
            let selected = self.capture(&mut tx, &row, &input, tenant).await?;
            let root = self.archive_root.clone();
            let locator = input.clone();
            let expected_tenant = tenant.to_owned();
            let (archive, prepared, captured_at) = tokio::task::spawn_blocking(move || {
                if let SelectedWebCaptureV1::Pdf(snapshot) = &selected {
                    let archive = web_capture_archive::read_archived_pdf_v1(&root, snapshot)
                        .map_err(|_| Failure::ArchiveUnavailable)?;
                    let prepared =
                        prepare_raw_pdf_registration_v1(&locator, &expected_tenant, &archive)?;
                    let captured_at = Ok(snapshot.captured_at_utc.clone());
                    return Ok((
                        RegisteredArchive::Pdf(archive),
                        prepared.source,
                        captured_at,
                    ));
                }
                let archive = web_capture_archive::read_selected_capture_v1(&root, &selected)
                    .map_err(|_| Failure::ArchiveUnavailable)?;
                let html =
                    std::str::from_utf8(archive.html()).map_err(|_| Failure::UnsupportedContent)?;
                let (url, final_url, hash, length) = match &selected {
                    SelectedWebCaptureV1::Pdf(_) => return Err(Failure::UnsupportedContent),
                    SelectedWebCaptureV1::Page(page) => (
                        &page.source_url,
                        &page.final_url,
                        &page.content_hash,
                        page.body_bytes,
                    ),
                    SelectedWebCaptureV1::Crawl { page, .. } => (
                        &page.target.url,
                        &page.final_url,
                        &page.content_hash,
                        page.body_bytes,
                    ),
                };
                let prepared = prepare_raw_source_registration_v1(
                    &locator, url, final_url, hash, length, html,
                )?;
                let captured_at = match selected {
                    SelectedWebCaptureV1::Pdf(_) => return Err(Failure::UnsupportedContent),
                    SelectedWebCaptureV1::Page(page) => Ok(page.captured_at_utc),
                    SelectedWebCaptureV1::Crawl { page, .. } => Err(page.captured_at_unix_millis),
                };
                Ok::<_, Failure>((RegisteredArchive::Html(archive), prepared, captured_at))
            })
            .await
            .map_err(|_| terminal(Failure::ArchiveUnavailable))?
            .map_err(terminal)?;
            let (body, evidence, extractor) = match &archive {
                RegisteredArchive::Html(html) => (
                    RawSnapshotBody::Html(
                        std::str::from_utf8(html.html())
                            .map_err(|_| terminal(Failure::UnsupportedContent))?,
                    ),
                    html.evidence(),
                    "primitives::html_sections@2",
                ),
                RegisteredArchive::Pdf(pdf) => {
                    let snapshot = pdf.snapshot();
                    (
                        RawSnapshotBody::Pdf(RawPdfArchiveRef {
                            snapshot_key: &snapshot.snapshot_key,
                            evidence_key: &snapshot.evidence_key,
                            content_hash: &snapshot.content_hash,
                            body_bytes: snapshot.body_bytes,
                        }),
                        pdf.evidence(),
                        "source_pdf::sections@1",
                    )
                }
            };
            let sections = prepared
                .sections
                .sections
                .iter()
                .map(|section| RawSectionWrite {
                    heading_path: &section.heading_path,
                    heading_level: section.heading_level,
                    section_order: section.section_order,
                    section_type: section.section_type.storage_label(),
                    content_md: &section.content_md,
                    content_hash: &section.content_hash,
                })
                .collect::<Vec<_>>();
            let observation = SourceObservation {
                capture_dispatch_key: &input.capture_dispatch_key,
                capture_sha256: &row.capture_sha256,
                registration_dispatch_key: &checked.execution_key,
                capture_run_id: row.capture_run_id,
                capture_parent_run: &row.capture_parent_run,
                capture_child_run: &row.capture_child_run,
                source_url: &prepared.source_url,
                final_url: &prepared.final_url,
                redirect_chain: &evidence.visited_urls,
            };
            let content = RawContent {
                extractor,
                content_hash: &prepared.content_hash,
                section_count: sections.len(),
            };
            let inserted = insert_raw_snapshot_in_tx(
                &mut tx,
                &RawSnapshotWrite {
                    source_url: &prepared.source_url,
                    domain: &prepared.domain,
                    dtype: "unclassified",
                    status_code: i32::from(evidence.status_code),
                    captured_at: match &captured_at {
                        Ok(utc) => RawSnapshotTime::CapturedUtc(utc),
                        Err(millis) => RawSnapshotTime::CapturedUnixMillis(*millis),
                    },
                    content_type: &evidence.content_type,
                    final_url: &prepared.final_url,
                    redirect_chain: &evidence.visited_urls,
                    robots_trace: &evidence.robots_by_url,
                    source_observation: &observation,
                    title: &prepared.title,
                    meta_desc: &prepared.meta_desc,
                    canonical: &prepared.canonical,
                    word_count: prepared.word_count,
                    content: &content,
                    body,
                    sections: &sections,
                },
            )
            .await
            .map_err(|_| terminal(Failure::PersistenceDenied))?;
            if inserted.content_hash != input.content_hash {
                return Err(terminal(Failure::ContentMismatch));
            }
            let recorded = record(Some(inserted.page_id))
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
            if recorded.1 != inserted.page_id
                || recorded.2 != inserted.section_ids
                || recorded.3 != prepared.final_url
            {
                return Err(terminal(Failure::ReceiptConflict));
            }
            recorded
        };
        let (receipt_id, page_id, section_ids, final_url) = recorded;
        let output = RawSourceRecordV1 {
            capture: input.clone(),
            final_url,
            page_id,
            section_ids,
        };
        if !output.matches_capture(&input) {
            return Err(terminal(Failure::ReceiptConflict));
        }
        let payload =
            serde_json::to_vec(&output).map_err(|_| terminal(Failure::ReceiptConflict))?;
        let receipt_bytes = serde_json::to_vec(&RegistrationReceipt {
            receipt_id,
            dispatch_execution_key: &checked.execution_key,
            record_payload_hash: owner_content_hash(&payload),
        })
        .map_err(|_| terminal(Failure::ReceiptConflict))?;
        let contract = RegisterRawSourceV1::contract();
        let port = PortId::from("record");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("pg.raw_source.register:{receipt_id}"),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(
            &result,
            DAG_MAX_RESULT_BYTES,
            "Raw source registration result",
        )
        .map_err(|_| terminal(Failure::ResultTooLarge))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal(Failure::ReceiptConflict))?;
        tx.commit().await.map_err(sql_error)?;
        Ok(result)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        failure.code(),
    )))
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|error| error.code());
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01" | "55P03"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            Failure::OutcomeUnknown.code(),
        )))
    } else {
        terminal(Failure::AdmissionDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_exact_raw_registration_and_strict_locator() {
        let document = catalog_document(&"a".repeat(40)).unwrap();
        assert_eq!(document["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            document["entries"][0]["contract"],
            serde_json::to_value(RegisterRawSourceV1::contract()).unwrap()
        );
        assert!(catalog_document("dev").is_err());
        let mut input = RawSourceCaptureV1 {
            context_key: "context".into(),
            capture_dispatch_key: "a".repeat(64),
            source_url: "https://example.org/".into(),
            content_hash: "b".repeat(64),
        };
        assert_eq!(decode(&serde_json::to_vec(&input).unwrap()).unwrap(), input);
        input.source_url = "file:///etc/passwd".into();
        assert!(decode(&serde_json::to_vec(&input).unwrap()).is_err());
    }
}
