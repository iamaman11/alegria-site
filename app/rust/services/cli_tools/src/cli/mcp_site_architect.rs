// Native stdio MCP adapter for authoring, receipt inspection, the separately
// credentialed read-only V2 operator bridge, and local Docker startup diagnostics.

const SITE_ARCHITECT_MCP_PROTOCOL: &str = "2025-11-25";
// Two sealed plans and two V2 receipts may each reach the existing 512 KiB
// DAG boundary; allow envelope overhead, without accepting unbounded input.
const SITE_ARCHITECT_MCP_MAX_MESSAGE_BYTES: usize = 3 * 1024 * 1024;
// Recipe authoring is much smaller than the transport envelope needed for
// comparing two already bounded saved V2 receipts. Enforce the distinction
// on the server, not just in the advertised MCP JSON Schema.
const SITE_ARCHITECT_MCP_AUTHORING_MAX_BYTES: usize = 2 * SITE_ARCHITECT_RECIPE_MAX_BYTES as usize + 4096;
const SITE_ARCHITECT_MCP_MAX_RECIPE_EDITS: usize = 128;
const SITE_ARCHITECT_MCP_MAX_SCOPE_ID_BYTES: usize = 128;
const SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES: u64 =
    seo_application::site_architect::DAG_READ_MAX_REPLY_BYTES as u64;
const SITE_ARCHITECT_MCP_OPERATOR_REQUEST_MAX_BYTES: usize = 256;

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpRunStatus {
    #[schemars(schema_with = "mcp_canonical_uuid_schema")]
    canonical_run_id: uuid::Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_progress: Option<bool>,
}

/// The private reader sends a redacted, bounded status—not a provider receipt.
/// Keep a strict wire DTO: a compromised transport must not smuggle arbitrary
/// strings or fields into the model's conversation.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct McpOwnerRunReport {
    operation: String,
    status: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    canonical_run_id: Option<uuid::Uuid>,
    #[serde(default)]
    parent_workflow_run_id: Option<String>,
    #[serde(default)]
    plan_hash: Option<String>,
    #[serde(default)]
    parent_start_sha256: Option<String>,
    #[serde(default)]
    step_count: Option<usize>,
    #[serde(default)]
    owner_result_count: Option<usize>,
    #[serde(default)]
    result_blake3: Option<String>,
    #[serde(default)]
    trace: Option<seo_application::site_architect::OperationDagReadTraceV1>,
    #[serde(default)]
    trace_v2: Option<seo_application::site_architect::OperationDagReadTraceV2>,
    #[serde(default)]
    progress: Option<seo_application::site_architect::OperationDagReadProgressV1>,
    #[serde(default)]
    governance_currently_active: Option<bool>,
    #[serde(default)]
    temporal_history_attestation: Option<String>,
    #[serde(default)]
    owner_receipt_attestation: Option<String>,
    #[serde(default)]
    source_authentication: Option<String>,
    next_action: String,
}

/// The status tool exposes only a bounded server-History observation, never a
/// provider receipt, claim of source authentication, or permission to Start.
/// Derive the MCP schema from this exact serialized response DTO.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct McpReadStatusOutputV1 {
    status: String,
    operation: &'static str,
    #[schemars(schema_with = "mcp_canonical_uuid_schema")]
    canonical_run_id: uuid::Uuid,
    parent_workflow_run_id: String,
    plan_hash: String,
    parent_start_sha256: String,
    step_count: usize,
    owner_result_count: usize,
    result_blake3: Option<String>,
    governance_currently_active: bool,
    temporal_history_attestation: &'static str,
    owner_receipt_attestation: &'static str,
    source_authentication: &'static str,
    execution_control: &'static str,
    next_action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<seo_application::site_architect::OperationDagReadTraceV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_v2: Option<seo_application::site_architect::OperationDagReadTraceV2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<seo_application::site_architect::OperationDagReadProgressV1>,
    /// UI-friendly summary derived only from independently checked server
    /// History observations, never an owner/provider attestation.
    #[serde(skip_serializing_if = "Option::is_none")]
    step_outcomes: Option<Vec<seo_application::site_architect::ObservedStepOutcome>>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct McpCall {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(rename = "_meta", default)]
    _meta: Option<Value>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpNewRecipe {
    #[schemars(length(min = 1, max = 128))]
    tenant_id: String,
    #[schemars(length(min = 1, max = 128))]
    run_id: String,
}

/// A trusted one-step draft scaffold. The author supplies only identity and
/// the exact installed operation reference; input source identities, owner
/// routes and provider parameters cannot be invented by this helper.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpPrepareStep {
    #[schemars(length(min = 1, max = 128))]
    tenant_id: String,
    #[schemars(length(min = 1, max = 128))]
    run_id: String,
    #[schemars(length(min = 1, max = 64))]
    step_id: String,
    operation: seo_application::site_architect::OperationRef,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpOneRecipe {
    recipe: seo_application::site_architect::SiteRecipe,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpOneOperation {
    operation: seo_application::site_architect::OperationRef,
    #[serde(default)]
    parameters: Option<seo_application::site_architect::RecipeParameters>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpEditRecipe {
    recipe: seo_application::site_architect::SiteRecipe,
    #[schemars(length(min = 1, max = 128))]
    changes: Vec<seo_application::site_architect::RecipeChange>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpTwoRecipes {
    first: seo_application::site_architect::SiteRecipe,
    second: seo_application::site_architect::SiteRecipe,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpSavedExecution {
    plan: seo_application::site_architect::ExecutionPlan,
    receipt: seo_application::site_architect::OperationDagReceiptV1,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpCompareExecutions {
    first: McpSavedExecution,
    second: McpSavedExecution,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpNeedEvidence {
    batch: seo_application::site_architect::ConsumerNeedEvidenceBatchV1,
}

/// A tool error is not a successful owner-validation or Temporal result.
/// Keep its schema as a separate variant so callers cannot confuse a local
/// preview with an admitted execution, while preserving the existing error
/// wire format and its bounded, redacted diagnostics.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)] // Schema-only projection of the already emitted redacted problem wire.
#[serde(deny_unknown_fields)]
struct McpSafeProblem {
    status: String,
    code: String,
    message: String,
    next_action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    incompatible_input: Option<Value>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)] // Only used to derive MCP outputSchema, not a second adapter.
#[serde(untagged)]
enum McpOperationOutput {
    Inspection(seo_application::site_architect::OperationInspection),
    Uninstalled(seo_application::site_architect::UninstalledMatrixActionInspectionV1),
    Problem(McpSafeProblem),
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum McpToolsOutput {
    Catalog(SiteArchitectToolsReportV1),
    Guide(seo_application::site_architect::matrix::ProductGuide),
    Problem(McpSafeProblem),
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum McpOneStepOutput {
    Preview(SiteArchitectOneStepPreviewV1),
    Problem(McpSafeProblem),
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum McpReadStatusOutput {
    Observed(McpReadStatusOutputV1),
    Problem(McpSafeProblem),
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum McpDemandPageOutput {
    Verified(seo_application::site_architect::DemandRunPageV1),
    Prepared(McpPreparedDemandPage),
    Problem(McpSafeProblem),
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpDemandReadInput {
    #[schemars(schema_with = "mcp_canonical_uuid_schema")]
    canonical_run_id: uuid::Uuid,
    demand_page: seo_application::site_architect::DemandPageRequestV1,
    prepare_peer: Option<seo_application::site_architect::DemandPeerTargetV1>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct McpPreparedDemandPage {
    verified_page: seo_application::site_architect::DemandRunPageV1,
    preparation: seo_application::site_architect::PreparedDemandPeerBatchV1,
}

fn mcp_object_schema(fields: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": fields,
        "required": required,
        "additionalProperties": false,
    })
}

fn mcp_canonical_uuid_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"string","format":"uuid","minLength":36,"maxLength":36})
}

fn mcp_input_dto_schema<T: schemars::JsonSchema>() -> schemars::Schema {
    fn strip_annotations(schema: &mut schemars::Schema) {
        if let Some(object) = schema.as_object_mut() {
            object.remove("title");
            object.remove("description");
        }
        schemars::transform::transform_subschemas(&mut strip_annotations, schema);
    }
    schemars::generate::SchemaSettings::draft2020_12()
        .for_deserialize()
        .with(|settings| settings.meta_schema = None)
        .with_transform(strip_annotations)
        .into_generator()
        .into_root_schema_for::<T>()
}

// Output schemas describe the serialized, typed root fields. Deep receipt,
// matrix and History DTOs are available through the Rust contracts themselves;
// serializing their entire nested definitions into each tools/list entry makes
// one MCP response exceed the existing bounded catalog budget. Preserve
// source-derived success/error union variants, but compact nested fields and
// remove all $refs so a bounded catalog never advertises broken references.
fn mcp_output_field_schema(
    field: &Value,
    definitions: &serde_json::Map<String, Value>,
    ref_budget: usize,
    expand_step_fields: bool,
) -> Value {
    if ref_budget > 0 {
        if let Some(name) = field
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| reference.strip_prefix("#/$defs/"))
        {
            if let Some(definition) = definitions.get(name) {
                return mcp_output_field_schema(
                    definition,
                    definitions,
                    ref_budget - 1,
                    expand_step_fields,
                );
            }
        }
    }
    let mut summary = serde_json::Map::new();
    for key in ["type", "format", "enum", "const"] {
        if let Some(value) = field.get(key) {
            summary.insert(key.to_owned(), value.clone());
        }
    }
    for alternative in ["anyOf", "oneOf", "allOf"] {
        if let Some(branches) = field.get(alternative).and_then(Value::as_array) {
            summary.insert(
                alternative.to_owned(),
                Value::Array(
                    branches
                        .iter()
                        .map(|branch| {
                            mcp_output_field_schema(
                                branch,
                                definitions,
                                ref_budget,
                                expand_step_fields,
                            )
                        })
                        .collect(),
                ),
            );
        }
    }
    if let Some(items) = field.get("items") {
        summary.insert(
            "items".to_owned(),
            mcp_output_field_schema(items, definitions, ref_budget, expand_step_fields),
        );
    }
    // The per-step diagnostics are small and are the principal result that
    // users need to interpret. Preserve their machine-readable state/failure
    // enum and event/receipt field types, while keeping bulky provider/History
    // payloads at the usual bounded root-only MCP schema depth.
    if expand_step_fields {
        if let Some(properties) = field.get("properties").and_then(Value::as_object) {
            summary.insert(
                "properties".to_owned(),
                Value::Object(
                    properties
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.clone(),
                                mcp_output_field_schema(value, definitions, ref_budget, false),
                            )
                        })
                        .collect(),
                ),
            );
            if let Some(required) = field.get("required") {
                summary.insert("required".to_owned(), required.clone());
            }
            summary.insert("additionalProperties".to_owned(), json!(false));
        }
    }
    Value::Object(summary)
}

fn mcp_output_variant_schema(
    field: &Value,
    definitions: &serde_json::Map<String, Value>,
) -> Value {
    let mut current = field;
    // Only follow references generated from our own Rust DTO, never an
    // arbitrary caller-provided pointer. Ref cycles fail closed as an opaque
    // output branch instead of leaving a dangling reference in MCP.
    for _ in 0..8 {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            break;
        };
        let Some(name) = reference.strip_prefix("#/$defs/") else {
            break;
        };
        let Some(resolved) = definitions.get(name) else {
            break;
        };
        current = resolved;
    }
    let mut summary = json!({"type":"object"});
    if let Some(properties) = current.get("properties").and_then(Value::as_object) {
        let compact = properties
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    mcp_output_field_schema(value, definitions, 8, name == "step_outcomes"),
                )
            })
            .collect::<serde_json::Map<String, Value>>();
        summary["properties"] = Value::Object(compact);
        summary["additionalProperties"] = json!(false);
    }
    if let Some(required) = current.get("required") {
        summary["required"] = required.clone();
    }
    summary
}

fn mcp_output_dto_schema<T: schemars::JsonSchema>() -> Value {
    let generated = schemars::generate::SchemaSettings::draft2020_12()
        .for_serialize()
        .with(|settings| settings.meta_schema = None)
        .into_generator()
        .into_root_schema_for::<T>();
    let schema =
        serde_json::to_value(generated).expect("generated Rust output schema must serialize");
    let definitions = schema
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // `#[serde(untagged)]` response unions are represented as `anyOf`. Each
    // variant is still sourced from its Rust output DTO, and no nested $defs
    // is copied into the frequently requested MCP tools/list response.
    if let Some(variants) = schema.get("anyOf").and_then(Value::as_array) {
        return json!({
            "type":"object",
            "anyOf":variants.iter().map(|variant| {
                mcp_output_variant_schema(variant, &definitions)
            }).collect::<Vec<_>>()
        });
    }
    mcp_output_variant_schema(&schema, &definitions)
}

fn mcp_site_architect_tools() -> Value {
    json!({"nextCursor":PLAN_PREVIEW_CURSOR,"tools":[
        {
            "name":"site_architect_tools", "title":"Task guide and catalog",
            "description":"{} lists contracts. Use guide: tasks, then U01, then S01 for related operations and gaps. No execution.",
            "inputSchema":mcp_object_schema(json!({"guide":{"type":"string","minLength":3,"maxLength":5}}), &[]),
            "outputSchema":mcp_output_dto_schema::<McpToolsOutput>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_operation", "title":"Inspect operation",
            "description":"Inspect an exact version. Missing owner returns NOT_READY without validation or Start.",
            "inputSchema":mcp_input_dto_schema::<McpOneOperation>(),
            "outputSchema":mcp_output_dto_schema::<McpOperationOutput>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_one_step", "title":"Preview one step",
            "description":"Preview one-node DAG. No source, validation or grant verified.",
            "inputSchema":mcp_input_dto_schema::<McpOneRecipe>(),
            "outputSchema":mcp_output_dto_schema::<McpOneStepOutput>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_run_status", "title":"Run status",
            "description":"Read tenant-scoped run UUID, progress and History. No owner receipt proof.",
            "inputSchema":mcp_input_dto_schema::<McpRunStatus>(),
            "outputSchema":mcp_output_dto_schema::<McpReadStatusOutput>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_read_demand", "title":"Demand results",
            "description":"Page completed run by UUID, offset and limit (1–250). Checks History and paid receipt. prepare_peer (1–16) returns inputs only. No inference, payment or Start.",
            "inputSchema":mcp_input_dto_schema::<McpDemandReadInput>(),
            "outputSchema":mcp_output_dto_schema::<McpDemandPageOutput>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":site_architect_docker::STATUS_TOOL, "title":"Docker status",
            "description":"Read Windows engine and container counts.",
            "inputSchema":mcp_input_dto_schema::<site_architect_docker::StatusInput>(),
            "outputSchema":mcp_output_dto_schema::<site_architect_docker::EngineReport>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":site_architect_docker::PROBE_TOOL, "title":"Docker probe",
            "description":"RUN/OBSERVE/REMOVE an owned hello-world probe. OBSERVE uncertain outcomes by ID; REMOVE only exited owned probes.",
            "inputSchema":mcp_input_dto_schema::<site_architect_docker::ProbeInput>(),
            "outputSchema":mcp_output_dto_schema::<site_architect_docker::ProbeReport>(),
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_new", "title":"New recipe",
            "description":"Create a scoped draft; cannot run.",
            "inputSchema":mcp_input_dto_schema::<McpNewRecipe>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_prepare_step", "title":"Draft step",
            "description":"Prepare an unbound draft for a versioned trusted operation; no source, validation or Start.",
            "inputSchema":mcp_input_dto_schema::<McpPrepareStep>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_edit", "title":"Edit recipe",
            "description":"Edit typed draft atomically; no auto-linking or grant.",
            "inputSchema":mcp_input_dto_schema::<McpEditRecipe>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_check", "title":"Check recipe",
            "description":"Check local typed DAG compatibility; not admission.",
            "inputSchema":mcp_input_dto_schema::<McpOneRecipe>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_diff", "title":"Compare recipes",
            "description":"Compare recipe hashes; no live outcome claims.",
            "inputSchema":mcp_input_dto_schema::<McpTwoRecipes>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_connections", "title":"Suggest bindings",
            "description":"Suggest exact-schema bindings without cycles; not admitted.",
            "inputSchema":mcp_input_dto_schema::<McpOneRecipe>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_inspect", "title":"Inspect receipt",
            "description":"Inspect sealed V2 plan and receipt in memory; no paths or attestation.",
            "inputSchema":mcp_input_dto_schema::<McpSavedExecution>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_compare_results", "title":"Compare receipts",
            "description":"Compare two sealed V2 receipts by hash; no History attestation.",
            "inputSchema":mcp_input_dto_schema::<McpCompareExecutions>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        },
        {
            "name":"site_architect_evidence", "title":"Assess user needs",
            "description":"Group primary consumer-source claims; no provider attestation.",
            "inputSchema":mcp_input_dto_schema::<McpNeedEvidence>(),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}
        }
    ]})
}

fn mcp_bad_arguments(_error: impl std::fmt::Display) -> Value {
    json!({
        "status":"invalid", "code":"invalid_tool_arguments",
        "message":"Tool arguments are not compatible with the declared typed schema.",
        "next_action":"Use this MCP tool's inputSchema and the installed owner parameter schema."
    })
}

fn mcp_site_architect_authoring_payload_too_large(payload: &impl serde::Serialize) -> bool {
    serde_json::to_vec(payload).map_or(true, |bytes| {
        bytes.len() > SITE_ARCHITECT_RECIPE_MAX_BYTES as usize
    })
}

fn mcp_site_architect_authoring_envelope_too_large(payload: &impl serde::Serialize) -> bool {
    serde_json::to_vec(payload).map_or(true, |bytes| bytes.len() > SITE_ARCHITECT_MCP_AUTHORING_MAX_BYTES)
}

fn mcp_site_architect_authoring_problem() -> Value {
    site_architect_problem(
        "authoring_payload_too_large",
        "siteArchitect authoring input exceeds the bounded recipe and edit budget.",
        "Limit each recipe to 256 KiB, each edit batch to 128 changes and split large experiments into separate recipes.",
    )
}

fn mcp_site_architect_scope_id_is_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= SITE_ARCHITECT_MCP_MAX_SCOPE_ID_BYTES
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn mcp_edit_preview_status(preview_status: &str) -> &'static str {
    match preview_status {
        "valid_preview_only" => "draft_validated",
        "pending_owner_parameter_validation" => "draft_pending_owner_parameter_validation",
        // An unknown future preview state must not be upgraded to validated.
        _ => "draft_unverified",
    }
}

fn mcp_operator_read_unavailable() -> Value {
    site_architect_problem(
        "operator_read_unavailable_or_untrusted",
        "The separately credentialed read-only Temporal operator is unavailable or rejected the request.",
        "Ask the operator to check the private Unix bridge, tenant-scoped read role, independent governance and actual server Histories. A refused read does not prove a Workflow has not started.",
    )
}

fn mcp_operator_read_result(
    response: &[u8],
    canonical_run_id: uuid::Uuid,
    catalog: &SiteArchitectCatalog,
) -> Option<(Value, bool)> {
    if response.is_empty() || response.len() > SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES as usize {
        return None;
    }
    let report: McpOwnerRunReport = serde_json::from_slice(response).ok()?;
    if report.operation != "read_operation_dag_run_v2" || report.next_action.len() > 512 {
        return None;
    }
    if report.status == "refused" {
        if report.code.as_deref() != Some("run_unavailable_or_untrusted")
            || report.canonical_run_id.is_some()
            || report.trace.is_some()
            || report.trace_v2.is_some()
            || report.progress.is_some()
        {
            return None;
        }
        return Some((mcp_operator_read_unavailable(), true));
    }
    let step_count = report.step_count?;
    if report.code.is_some()
        || report.canonical_run_id != Some(canonical_run_id)
        || !(1..=seo_application::site_architect::DAG_MAX_NODES).contains(&step_count)
        || report.governance_currently_active.is_none()
        || report.source_authentication.as_deref() != Some("not_independently_attested")
        || report.owner_receipt_attestation.as_deref() != Some("not_independently_verified")
    {
        return None;
    }
    let workflow_run_id = report.parent_workflow_run_id.as_deref()?;
    let parsed_workflow_run_id = uuid::Uuid::parse_str(workflow_run_id).ok()?;
    if parsed_workflow_run_id.is_nil() || parsed_workflow_run_id.to_string() != workflow_run_id {
        return None;
    }
    let is_sha = |sha: &str| {
        sha.len() == 64
            && sha
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let plan_hash = report.plan_hash.as_deref()?;
    let start_hash = report.parent_start_sha256.as_deref()?;
    if !is_sha(plan_hash)
        || !is_sha(start_hash)
        || report
            .result_blake3
            .as_deref()
            .is_some_and(|hash| !is_sha(hash))
    {
        return None;
    }
    let (next_action, valid_count, requires_result, expected_history_proof) = match report.status.as_str() {
        "temporal_running" => (
            "Wait for the same native Temporal Workflow; read this business run again after completion.",
            0,
            false,
            "exact_server_parent_start_only",
        ),
        "temporal_completed_owner_unverified" => (
            "Obtain independently attested owner SQL/provider receipt and source evidence before using the result as SEO evidence.",
            step_count,
            true,
            "exact_server_parent_validation_and_effect_child_histories",
        ),
        "temporal_failed" | "temporal_canceled" | "temporal_timed_out"
        | "temporal_terminated" | "temporal_continued_as_new" => (
            "Inspect the exact native Temporal terminal History with the installed operator; never blindly retry an uncertain external effect.",
            0,
            false,
            "exact_server_parent_start_and_terminal_event",
        ),
        _ => return None,
    };
    if report.owner_result_count != Some(valid_count)
        || requires_result != report.result_blake3.is_some()
        || report.temporal_history_attestation.as_deref() != Some(expected_history_proof)
    {
        return None;
    }
    match &report.trace {
        Some(trace)
            if requires_result
                && step_count > 1
                && trace.has_valid_shape(step_count)
                && trace
                    .steps
                    .iter()
                    .all(|step| catalog.catalog().contract(&step.operation).is_some()) => {}
        None if !requires_result || step_count == 1 => {}
        _ => return None,
    }
    // V2 is purely observational and additive to the already verified V1
    // identity/edge trace. Reject a self-consistent yet contradictory V2
    // projection instead of giving two different answers for one native run.
    match &report.trace_v2 {
        Some(trace_v2)
            if requires_result
                && trace_v2.has_valid_shape(step_count)
                && trace_v2
                    .steps
                    .iter()
                    .all(|step| catalog.catalog().contract(&step.operation).is_some())
                && report.trace.as_ref().is_none_or(|trace_v1| {
                    trace_v1.steps.iter().zip(trace_v2.steps.iter()).all(|(v1, v2)| {
                        v1.operation == v2.operation
                            && v1.input_steps == v2.input_steps
                            && v1.child_workflow_id == v2.child_workflow_id
                            && v1.child_run_id == v2.child_run_id
                            && v1.receipt_blake3 == v2.receipt_blake3
                    })
                }) => {}
        None => {}
        _ => return None,
    }
    let next_action = match &report.progress {
        Some(progress)
            if !requires_result
                && progress.has_valid_shape(step_count)
                && progress
                    .steps
                    .iter()
                    .all(|step| catalog.catalog().contract(&step.operation).is_some()) =>
        {
            if progress.steps.iter().any(|step| step.validation.failed()) {
                "Inspect the indicated validation Child event with the operator and correct its input or owner configuration."
            } else if progress.steps.iter().any(|step| step.execution.failed()) {
                "Inspect the indicated execution Child event and reconcile any owner effect before another Start."
            } else {
                next_action
            }
        }
        Some(_) => return None,
        None => next_action,
    };
    // Observed Temporal server timing fields remain read-only, not a provider
    // latency/billing attestation or independent result readback. A single
    // serialized type drives this wire response and its MCP outputSchema.
    let step_outcomes = if let Some(progress) = &report.progress {
        Some(progress.steps.iter().map(|step| step.observed_outcome()).collect())
    } else if let Some(trace) = &report.trace_v2 {
        Some(trace.steps.iter().map(|step| step.observed_outcome()).collect())
    } else {
        report.trace.as_ref().map(|trace| {
            trace.steps.iter().map(|step| step.observed_outcome()).collect()
        })
    };
    let result = McpReadStatusOutputV1 {
        status: report.status,
        operation: "read_operation_dag_run_v2",
        canonical_run_id,
        parent_workflow_run_id: workflow_run_id.to_owned(),
        plan_hash: plan_hash.to_owned(),
        parent_start_sha256: start_hash.to_owned(),
        step_count,
        owner_result_count: valid_count,
        result_blake3: report.result_blake3,
        governance_currently_active: report.governance_currently_active.unwrap_or(false),
        temporal_history_attestation: expected_history_proof,
        owner_receipt_attestation: "not_independently_verified",
        source_authentication: "not_independently_attested",
        execution_control: "read_only_no_start_or_retry",
        next_action,
        trace: report.trace,
        // Observed server timings are not provider latency or billing proof.
        trace_v2: report.trace_v2,
        progress: report.progress,
        step_outcomes,
    };
    Some((json!(result), false))
}

#[cfg(unix)]
fn mcp_operator_socket_read<T: serde::Serialize>(locator: &T) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    use std::os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    };
    use std::time::Duration;

    // Both names belong exclusively to the installed MCP process. The model
    // supplies only canonical_run_id. An empty or user-settable socket path in
    // tool arguments must never be converted into privileged owner authority.
    let configured_path = std::env::var("OPERATION_DAG_READ_V2_SOCKET_PATH").ok()?;
    let expected_uid_text = std::env::var("OPERATION_DAG_READ_V2_OPERATOR_UID").ok()?;
    let expected_uid = expected_uid_text.parse::<u32>().ok()?;
    if expected_uid.to_string() != expected_uid_text
        || configured_path.len() > 100
        || !configured_path.starts_with('/')
    {
        return None;
    }
    let path = std::path::Path::new(&configured_path);
    if !path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return None;
    }
    let parent = path.parent()?;
    let parent_info = std::fs::symlink_metadata(parent).ok()?;
    let socket_info = std::fs::symlink_metadata(path).ok()?;
    if !parent_info.file_type().is_dir()
        || parent_info.uid() != expected_uid
        || parent_info.mode() & 0o7777 != 0o2710
        || !socket_info.file_type().is_socket()
        || socket_info.uid() != expected_uid
        || socket_info.gid() != parent_info.gid()
        || socket_info.mode() & 0o777 != 0o660
    {
        return None;
    }
    // No symlink, group/world-writeable parent or attacker-replaced ancestor.
    // The leaf directory and socket are owned by a separate, trusted Unix UID;
    // this unprivileged MCP client cannot alter the operator's private DSN.
    for ancestor in parent.ancestors().skip(1) {
        let metadata = std::fs::symlink_metadata(ancestor).ok()?;
        if !metadata.file_type().is_dir() || metadata.mode() & 0o022 != 0 {
            return None;
        }
    }
    let mut socket = UnixStream::connect(path).ok()?;
    socket
        .set_read_timeout(Some(Duration::from_secs(37)))
        .ok()?;
    socket
        .set_write_timeout(Some(Duration::from_secs(3)))
        .ok()?;
    let mut request = serde_json::to_vec(locator).ok()?;
    request.push(b'\n');
    if request.len() > SITE_ARCHITECT_MCP_OPERATOR_REQUEST_MAX_BYTES {
        return None;
    }
    socket.write_all(&request).ok()?;
    socket.shutdown(std::net::Shutdown::Write).ok()?;
    let mut result = Vec::new();
    socket
        .take(SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES + 1)
        .read_to_end(&mut result)
        .ok()?;
    if result.len() > SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES as usize
        || result.last() != Some(&b'\n')
        || result[..result.len() - 1].contains(&b'\n')
    {
        return None;
    }
    result.pop();
    Some(result)
}

fn mcp_site_architect_run_status(args: Value, catalog: &SiteArchitectCatalog) -> (Value, bool) {
    #[cfg(not(unix))]
    let _ = catalog;
    if serde_json::to_vec(&args).map_or(true, |bytes| {
        bytes.len() > SITE_ARCHITECT_MCP_OPERATOR_REQUEST_MAX_BYTES
    }) {
        return (mcp_bad_arguments("bounded run locator required"), true);
    }
    let request: McpRunStatus = match serde_json::from_value(args.clone()) {
        Ok(parsed) => parsed,
        Err(_) => {
            return (
                mcp_bad_arguments("canonical run UUID and optional include_progress required"),
                true,
            )
        }
    };
    if request.canonical_run_id.is_nil()
        || args.get("canonical_run_id").and_then(Value::as_str)
            != Some(request.canonical_run_id.to_string().as_str())
    {
        return (mcp_bad_arguments("noncanonical business UUID"), true);
    }
    #[cfg(unix)]
    if let Some(response) = mcp_operator_socket_read(&request) {
        if let Some((result, is_error)) =
            mcp_operator_read_result(&response, request.canonical_run_id, catalog)
        {
            return (result, is_error);
        }
    }
    (mcp_operator_read_unavailable(), true)
}

fn mcp_demand_read_result(
    response: &[u8],
    request: &seo_application::site_architect::DemandRunPageRequestV1,
) -> Option<Value> {
    if response.is_empty() || response.len() > SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES as usize {
        return None;
    }
    let page: seo_application::site_architect::DemandRunPageV1 =
        serde_json::from_slice(response).ok()?;
    page.matches_request(request).then(|| json!(page))
}

fn mcp_site_architect_read_demand(args: Value) -> (Value, bool) {
    use seo_application::site_architect::DemandRunPageRequestV1;

    if mcp_site_architect_authoring_envelope_too_large(&args) {
        return (mcp_bad_arguments("bounded Demand run locator required"), true);
    }
    let input: McpDemandReadInput = match serde_json::from_value(args.clone()) {
        Ok(input) => input,
        Err(_) => return (mcp_bad_arguments("canonical UUID and typed demand_page required"), true),
    };
    let request = DemandRunPageRequestV1 {
        canonical_run_id: input.canonical_run_id,
        demand_page: input.demand_page,
    };
    if input.prepare_peer.as_ref().is_some_and(|target| {
        !target.valid_model()
            || request.demand_page.limit as usize
                > truth_domain::vector_embedding_contract::MAX_EMBEDDING_ITEMS
    }) {
        return (
            mcp_bad_arguments("peer preparation requires a general-text model and page limit 1–16"),
            true,
        );
    }
    if !request.valid()
        || args.get("canonical_run_id").and_then(Value::as_str)
            != Some(request.canonical_run_id.to_string().as_str())
        || serde_json::to_vec(&request).map_or(true, |bytes| {
            bytes.len() > SITE_ARCHITECT_MCP_OPERATOR_REQUEST_MAX_BYTES
        })
    {
        return (mcp_bad_arguments("canonical run UUID and page limit 1–250 required"), true);
    }
    #[cfg(unix)]
    if let Some(response) = mcp_operator_socket_read(&request) {
        if let Some(result) = mcp_demand_read_result(&response, &request) {
            if let Some(target) = input.prepare_peer.as_ref() {
                let Ok(page) = serde_json::from_value(result) else {
                    return (mcp_operator_read_unavailable(), true);
                };
                match seo_application::site_architect::prepare_demand_peer_batch(
                    &page, &request, target,
                ) {
                    Ok(preparation) => {
                        let prepared = McpPreparedDemandPage {
                            verified_page: page,
                            preparation,
                        };
                        if serde_json::to_vec(&prepared).map_or(true, |bytes| {
                            bytes.len() > SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES as usize
                        }) {
                            return (
                                mcp_bad_arguments("prepared page exceeds reply limit; reduce page size"),
                                true,
                            );
                        }
                        return (json!(prepared), false);
                    }
                    Err(_) => {
                        return (
                            mcp_bad_arguments("verified page cannot prepare the selected peer batch"),
                            true,
                        );
                    }
                }
            }
            return (result, false);
        }
    }
    (
        site_architect_problem(
            "demand_read_unavailable_or_untrusted",
            "No independently verified Demand page could be read.",
            "Check the completed run and configured read-only receipt capability; if the reply is too large, use a smaller page. Never start a new paid request to read an existing result.",
        ),
        true,
    )
}

fn mcp_site_architect_call(
    name: &str,
    args: Value,
    catalog: &seo_application::site_architect::SiteArchitectCatalog,
) -> (Value, bool) {
    use seo_application::site_architect::{
        compare_executions, diff_recipes, inspect_execution,
        preview_consumer_need_evidence, preview_recipe, revise_recipe, suggest_compatible_inputs,
        SiteRecipe,
    };

    // `tools/list` declares limits for model convenience, but the MCP caller
    // is untrusted and can bypass every JSON Schema annotation. This protects
    // the edit/diff/evidence paths without changing the larger saved-result
    // envelope or granting any path/Temporal/provider capability.
    if matches!(
        name,
        PLAN_PREVIEW_TOOL
            | "site_architect_operation"
            | "site_architect_one_step"
            | "site_architect_new"
            | "site_architect_prepare_step"
            | "site_architect_edit"
            | "site_architect_check"
            | "site_architect_diff"
            | "site_architect_connections"
            | "site_architect_evidence"
    ) && mcp_site_architect_authoring_envelope_too_large(&args)
    {
        return (mcp_site_architect_authoring_problem(), true);
    }
    // RecipeChange deliberately has no Serialize implementation. Bound the
    // client's original JSON edit array before deserializing it into the
    // strongly typed, deserialize-only edit commands.
    if name == "site_architect_edit"
        && args
            .get("changes")
            .is_some_and(|changes| mcp_site_architect_authoring_payload_too_large(changes))
    {
        return (mcp_site_architect_authoring_problem(), true);
    }

    match name {
        PLAN_PREVIEW_TOOL => mcp_plan_preview(args),
        source_preview::TOOL => source_preview::call(args),
        "site_architect_tools" => {
            let guide = match &args {
                Value::Null => None,
                Value::Object(fields) if fields.is_empty() => None,
                Value::Object(fields) if fields.len() == 1 && fields.get("guide").is_some_and(Value::is_string) => {
                    fields["guide"].as_str()
                }
                _ => return (mcp_bad_arguments("Use {} or a single guide string."), true),
            };
            match site_architect_tools_selection(catalog, guide) {
                Ok(report) => (report, false),
                Err(problem) => (problem, true),
            }
        }
        "site_architect_operation" => match serde_json::from_value::<McpOneOperation>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.operation)
                || input.parameters.as_ref().is_some_and(mcp_site_architect_authoring_payload_too_large) =>
            {
                (site_architect_problem("operation_settings_too_large", "Operation identifier or settings exceed the authoring limit.", "Use a bounded versioned operation reference and at most 256 KiB of JSON settings."), true)
            }
            Ok(input) => match site_architect_operation_inspection(
                catalog,
                &input.operation,
                input.parameters.as_ref(),
            ) {
                Ok(inspection) => (inspection, false),
                Err(problem) => (problem, true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_one_step" => match serde_json::from_value::<McpOneRecipe>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.recipe) =>
            {
                (site_architect_problem("one_step_recipe_too_large", "One-step recipe exceeds the 256 KiB authoring limit.", "Reduce the recipe input before checking this operation."), true)
            }
            Ok(input) => match site_architect_one_step_preview(&input.recipe, catalog) {
                Ok(preview) => (preview, false),
                Err(problem) => (problem, true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_run_status" => mcp_site_architect_run_status(args, catalog),
        "site_architect_read_demand" => mcp_site_architect_read_demand(args),
        site_architect_docker::STATUS_TOOL => {
            let args = if args.is_null() { json!({}) } else { args };
            let report = match serde_json::from_value::<site_architect_docker::StatusInput>(args) {
                Ok(_) => tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(site_architect_docker::local_status())
                }),
                Err(_) => site_architect_docker::invalid_status(),
            };
            (json!(report), report.status != site_architect_docker::Status::Ready)
        }
        site_architect_docker::PROBE_TOOL => {
            let report = match serde_json::from_value::<site_architect_docker::ProbeInput>(args) {
                Ok(input) => tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(site_architect_docker::local_probe(input))
                }),
                Err(_) => site_architect_docker::invalid_probe(),
            };
            (json!(report), report.status != site_architect_docker::Status::Ready)
        }
        "site_architect_new" => match serde_json::from_value::<McpNewRecipe>(args) {
            Ok(input) if mcp_site_architect_scope_id_is_valid(&input.tenant_id)
                && mcp_site_architect_scope_id_is_valid(&input.run_id) => {
                let recipe = SiteRecipe {
                    schema_revision: seo_application::site_architect::SITE_RECIPE_SCHEMA_REVISION,
                    scope: seo_application::site_architect::RunScope {tenant_id:input.tenant_id,run_id:input.run_id},
                    sources: Default::default(), steps: Vec::new(),
                };
                (json!({"status":"draft_unchecked","recipe":recipe,"execution":"not_started"}), false)
            }
            Ok(_) => (mcp_bad_arguments("tenant_id and run_id must be bounded identifiers"), true),
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_prepare_step" => match serde_json::from_value::<McpPrepareStep>(args) {
            Ok(input)
                if mcp_site_architect_scope_id_is_valid(&input.tenant_id)
                    && mcp_site_architect_scope_id_is_valid(&input.run_id)
                    && !input.step_id.is_empty()
                    && input.step_id.len() <= 64
                    && input.step_id.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
                    }) =>
            {
                match seo_application::site_architect::inspect_operation(
                    catalog, &input.operation, None,
                ) {
                    Ok(inspection) => {
                        let required_input_bindings: Vec<Value> = inspection.tool.inputs.iter()
                            .map(|(port, schema)| json!({
                                "port":port,
                                "schema":schema,
                                "binding":"unbound",
                                "owner_dto_validation":"required_not_run",
                                "source_authentication":"not_checked"
                            })).collect();
                        let has_required_inputs = !required_input_bindings.is_empty();
                        let step_id = match serde_json::from_value(json!(input.step_id)) {
                            Ok(id) => id,
                            Err(_) => return (mcp_bad_arguments("invalid typed step identifier"), true),
                        };
                        let recipe = SiteRecipe {
                            schema_revision: seo_application::site_architect::SITE_RECIPE_SCHEMA_REVISION,
                            scope: seo_application::site_architect::RunScope {
                                tenant_id:input.tenant_id,
                                run_id:input.run_id,
                            },
                            sources:Default::default(),
                            steps:vec![seo_application::site_architect::RecipeStep {
                                id:step_id,
                                operation:input.operation,
                                inputs:Default::default(),
                                parameters:Default::default(),
                                after:Default::default(),
                            }],
                        };
                        (json!({
                            "status":if has_required_inputs {"draft_input_bindings_required"} else {"draft_pending_local_check"},
                            "recipe":recipe,
                            "required_input_bindings":required_input_bindings,
                            "parameter_schema":inspection.tool.parameters,
                            "output_ports":inspection.tool.outputs,
                            "executable_owner":"not_verified",
                            "parameters":"not_checked",
                            "owner_validate_only":"required_not_run",
                            "source_authentication":"not_checked",
                            "operator_admission":"not_issued",
                            "execution":"not_started",
                            "next_action":"Bind each required input through site_architect_edit with a real source identity or compatible Produced step; set owner parameters, then call site_architect_check. Runtime authorization and independent ValidateOnly are still required before Start."
                        }), false)
                    },
                    Err(error) => (site_architect_safe_operation_problem(&error), true),
                }
            }
            Ok(_) => (mcp_bad_arguments("bounded scope and step identifiers required"), true),
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_edit" => match serde_json::from_value::<McpEditRecipe>(args) {
            Ok(input) if input.changes.len() > SITE_ARCHITECT_MCP_MAX_RECIPE_EDITS
                || mcp_site_architect_authoring_payload_too_large(&input.recipe) =>
            {
                (mcp_site_architect_authoring_problem(), true)
            }
            Ok(input) => match revise_recipe(&input.recipe, &input.changes) {
                Ok(recipe) if mcp_site_architect_authoring_payload_too_large(&recipe) =>
                    (mcp_site_architect_authoring_problem(), true),
                Ok(recipe) => match preview_recipe(&recipe, catalog) {
                    Ok(preview) => (json!({"status":mcp_edit_preview_status(preview.status),"recipe":recipe,"preview":preview}), false),
                    Err(error) => (json!({"status":"draft_needs_changes","recipe":recipe,"problem":site_architect_safe_recipe_problem(&error),"execution":"not_started"}), false),
                },
                Err(_) => (json!({"status":"invalid","code":"recipe_edit_rejected","message":"The requested edit cannot be applied to this versioned recipe.","next_action":"Fix the referenced step or batch; no partial edits were applied."}), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_check" => match serde_json::from_value::<McpOneRecipe>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.recipe) =>
                (mcp_site_architect_authoring_problem(), true),
            Ok(input) => match preview_recipe(&input.recipe, catalog) {
                Ok(preview) => (json!(preview), false),
                Err(error) => (site_architect_safe_recipe_problem(&error), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_diff" => match serde_json::from_value::<McpTwoRecipes>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.first)
                || mcp_site_architect_authoring_payload_too_large(&input.second) =>
            {
                (mcp_site_architect_authoring_problem(), true)
            }
            Ok(input) => match diff_recipes(&input.first, &input.second, catalog) {
                Ok(diff) => (json!(diff), false),
                Err(error) => (site_architect_safe_recipe_problem(&error), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_connections" => match serde_json::from_value::<McpOneRecipe>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.recipe) =>
                (mcp_site_architect_authoring_problem(), true),
            Ok(input) => match suggest_compatible_inputs(&input.recipe, catalog) {
                Ok(preview) => (json!(preview), false),
                Err(error) => (site_architect_safe_recipe_problem(&error), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_inspect" => match serde_json::from_value::<McpSavedExecution>(args) {
            Ok(input) => match inspect_execution(&input.plan, &input.receipt, catalog.catalog()) {
                Ok(inspection) => (json!(inspection), false),
                Err(error) => (json!(error.problem()), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_compare_results" => match serde_json::from_value::<McpCompareExecutions>(args) {
            Ok(input) => match compare_executions(
                &input.first.plan, &input.first.receipt,
                &input.second.plan, &input.second.receipt, catalog.catalog(),
            ) {
                Ok(comparison) => (json!(comparison), false),
                Err(error) => (json!(error.problem()), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        "site_architect_evidence" => match serde_json::from_value::<McpNeedEvidence>(args) {
            Ok(input) if mcp_site_architect_authoring_payload_too_large(&input.batch) =>
                (mcp_site_architect_authoring_problem(), true),
            Ok(input) => match preview_consumer_need_evidence(&input.batch) {
                Ok(assessment) => (json!(assessment), false),
                Err(_error) => (json!({
                    "status":"invalid", "code":"consumer_evidence_invalid",
                    "message":"Consumer evidence does not satisfy the installed typed source, hash or scope contract.",
                    "next_action":"Correct the typed source identities, hashes, tenant scope or bounded observations. Separate source/owner attestation remains required."
                }), true),
            },
            Err(error) => (mcp_bad_arguments(error), true),
        },
        _ => (json!({"status":"invalid","code":"tool_unavailable","message":"Unknown siteArchitect MCP tool","next_action":"Call tools/list to discover available tools."}), true),
    }
}

fn mcp_tool_result(data: Value, is_error: bool) -> Value {
    let text = data.to_string();
    json!({
        "content":[{"type":"text","text":text}],
        "structuredContent":data,
        "isError":is_error
    })
}

fn mcp_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn mcp_reply(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

/// One JSON-RPC message in, optionally one message out. Notifications produce
/// no response. Privileged operations are confined to the typed tool handlers.
fn mcp_site_architect_message(
    request: Value,
    catalog: &seo_application::site_architect::SiteArchitectCatalog,
) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none() {
        return Some(mcp_error(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid JSON-RPC request",
        ));
    }
    // Clients send initialization and other notifications without an id.
    let id = id?;
    let result = match method? {
        "initialize" => {
            json!({"protocolVersion":SITE_ARCHITECT_MCP_PROTOCOL,
                "capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":SITE_ARCHITECT_PRODUCT_NAME,"version":SITE_ARCHITECT_PRODUCT_VERSION},
                "instructions":"Local siteArchitect: trusted catalog, typed DAG authoring, one-step launch diagnostics, saved receipts, optional independently credentialed Temporal History, and local Windows Docker startup diagnostics. This stdio server does not issue user authorization, consume one-use grants, or start Temporal workflows."})
        }
        "ping" => json!({}),
        "tools/list" => match request.get("params").and_then(|params| params.get("cursor")) {
            None => mcp_site_architect_tools(),
            Some(Value::String(cursor)) if cursor == PLAN_PREVIEW_CURSOR => mcp_plan_preview_page(),
            Some(_) => return Some(mcp_error(id, -32602, "Invalid tools/list cursor")),
        },
        "tools/call" => {
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            return Some(match serde_json::from_value::<McpCall>(params) {
                Ok(call) => {
                    let (data, is_error) = mcp_site_architect_call(&call.name, call.arguments, catalog);
                    mcp_reply(id, mcp_tool_result(data, is_error))
                }
                Err(_) => mcp_error(id, -32602, "Invalid tools/call parameters"),
            });
        }
        _ => return Some(mcp_error(id, -32601, "Method not found")),
    };
    Some(mcp_reply(id, result))
}

fn mcp_bounded_line<R: std::io::BufRead>(input: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        let take = end.map_or(available.len(), |position| position + 1);
        if line.len().saturating_add(take) > SITE_ARCHITECT_MCP_MAX_MESSAGE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "MCP message exceeds 3 MiB boundary",
            ));
        }
        line.extend_from_slice(&available[..take]);
        input.consume(take);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

fn serve_site_architect_mcp<R: std::io::BufRead, W: std::io::Write>(
    mut input: R,
    mut output: W,
    catalog: &seo_application::site_architect::SiteArchitectCatalog,
) -> Result<()> {
    while let Some(line) = mcp_bounded_line(&mut input)? {
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        let response = match seo_application::parse_unique_json_bytes(&line) {
            Ok(request) => mcp_site_architect_message(request, catalog),
            Err(_) => Some(mcp_error(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn mcp_site_architect_server() -> Result<i32> {
    let catalog = site_architect_installed_catalog()?;
    serve_site_architect_mcp(std::io::stdin().lock(), std::io::stdout().lock(), &catalog)?;
    Ok(0)
}

#[cfg(test)]
mod site_architect_mcp_tests {
    use super::*;

    #[test]
    fn stdio_rejects_duplicate_nested_json_keys_before_dispatch() {
        let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"site_architect_operation","arguments":{"operation":{"id":"semantic.entity_spans","revision":1},"parameters":{"mode":"first","mode":"last"}}}}"#;
        let mut output = Vec::new();
        serve_site_architect_mcp(&input[..], &mut output, &catalog()).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(response["error"]["code"], -32700);
    }

    #[test]
    fn docker_tools_advertise_typed_schemas_and_reject_extra_arguments() {
        let catalog = mcp_site_architect_tools();
        for name in [site_architect_docker::STATUS_TOOL, site_architect_docker::PROBE_TOOL] {
            let tool = catalog["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap();
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert!(tool["outputSchema"]["properties"]["status"].is_object());
            let reply = tool_call(name, json!({"endpoint":"must-not-be-read"}));
            assert_eq!(reply["result"]["isError"], true);
            assert_eq!(reply["result"]["structuredContent"]["status"], "INVALID_ARGUMENT");
        }
    }

    #[test]
    fn user_facing_catalog_operation_one_step_and_status_use_rust_output_dtos() {
        let listed = mcp_site_architect_tools();
        let tools = listed["tools"].as_array().unwrap();
        for (name, required_fields) in [
            ("site_architect_tools", &["status", "operations", "matrix", "launch_readiness"][..]),
            ("site_architect_operation", &["status", "tool", "execution_readiness", "authoring_stage"][..]),
            ("site_architect_one_step", &["status", "operation", "preview", "operator_admission"][..]),
            ("site_architect_run_status", &["status", "canonical_run_id", "temporal_history_attestation", "owner_receipt_attestation"][..]),
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
            for field in required_fields {
                assert!(tool["outputSchema"]["anyOf"][0]["properties"][field].is_object(), "{name}.{field}");
            }
            // An authoring/status output must never falsely imply that its
            // presence provides a mutating Start capability.
            assert!(tool["outputSchema"]["anyOf"][0]["properties"].get("start_temporal").is_none());
            assert!(tool["outputSchema"].get("$defs").is_none(), "{name}");
        }
        let catalog_output = tools
            .iter()
            .find(|tool| tool["name"] == "site_architect_tools")
            .unwrap();
        assert_eq!(
            catalog_output["outputSchema"]["anyOf"][0]["properties"]["status"]["type"],
            "string"
        );
        assert_eq!(
            catalog_output["outputSchema"]["anyOf"][0]["properties"]["operations"]["type"],
            "array"
        );
        let read_output = tools
            .iter()
            .find(|tool| tool["name"] == "site_architect_run_status")
            .unwrap();
        assert_eq!(
            read_output["outputSchema"]["anyOf"][0]["properties"]["canonical_run_id"]["format"],
            "uuid"
        );
        // A ChatGPT client can reason about each operation's state and
        // failure class from tools/list without an out-of-band handwritten
        // enum table. The rest of the large History remains compact.
        let outcome_schema =
            &read_output["outputSchema"]["anyOf"][0]["properties"]["step_outcomes"];
        let array_schema = if outcome_schema.get("items").is_some() {
            outcome_schema
        } else {
            outcome_schema["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|branch| branch["type"] == "array")
                .unwrap()
        };
        let item = &array_schema["items"];
        assert_eq!(item["type"], "object");
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(item["properties"]["state"]["type"], "string");
        let observed_states = item["properties"]["state"]["enum"].as_array().unwrap();
        assert!(observed_states.contains(&json!("validation_failed")));
        assert!(observed_states.contains(&json!("completed_owner_unverified")));
        assert_eq!(item["properties"]["next_action"]["type"], "string");
        assert!(item["properties"]["failure_kind"].is_object());
        assert!(item["properties"]["observed_event_id"].is_object());
        assert!(item["properties"]["receipt_blake3"].is_object());

        let operation = tool_call("site_architect_operation", json!({
            "operation":{"id":"semantic.entity_spans","revision":1}, "parameters":{}
        }));
        assert_eq!(operation["result"]["isError"], false);
        let tool = tools.iter().find(|tool| tool["name"] == "site_architect_operation").unwrap();
        let declared = tool["outputSchema"]["anyOf"][0]["properties"].as_object().unwrap();
        let actual = operation["result"]["structuredContent"].as_object().unwrap();
        assert!(actual.keys().all(|key| declared.contains_key(key)));
        assert_eq!(actual["owner_validate_only"], "required_not_run");
        assert_eq!(actual["execution"], "not_started");

        let run_id = uuid::Uuid::new_v4();
        let serialized = serde_json::to_vec(&safe_owner_report(run_id)).unwrap();
        let (status, is_error) =
            mcp_operator_read_result(&serialized, run_id, &catalog()).unwrap();
        assert!(!is_error);
        let declared = tools.iter().find(|tool| tool["name"] == "site_architect_run_status")
            .unwrap()["outputSchema"]["anyOf"][0]["properties"].as_object().unwrap().clone();
        let actual = status.as_object().unwrap();
        assert!(actual.keys().all(|key| declared.contains_key(key)));
        assert_eq!(actual["owner_receipt_attestation"], "not_independently_verified");

        let catalog_response = tool_call("site_architect_tools", json!({}));
        assert_eq!(catalog_response["result"]["isError"], false);
        let declared = tools.iter().find(|tool| tool["name"] == "site_architect_tools")
            .unwrap()["outputSchema"]["anyOf"][0]["properties"].as_object().unwrap().clone();
        let actual = catalog_response["result"]["structuredContent"].as_object().unwrap();
        assert!(actual.keys().all(|key| declared.contains_key(key)));
        assert_eq!(actual["launch_readiness"]["mcp_start_exposed"], false);
        assert_eq!(actual["execution"], "not_started");

        let one_step = tool_call("site_architect_one_step", json!({"recipe":{
            "schema_revision":2,
            "scope":{"tenant_id":"lab","run_id":"single-schema-check"},
            "sources":{"mentions":{
                "schema":{"id":"semantic.entity_span_input","revision":1},
                "provenance":"unverified:local-test"
            }},
            "steps":[{"id":"extract", "operation":{"id":"semantic.entity_spans","revision":1},
                "inputs":{"input":{"source":"external","artifact":"mentions"}}, "parameters":{}}]
        }}));
        assert_eq!(one_step["result"]["isError"], false);
        let declared = tools.iter().find(|tool| tool["name"] == "site_architect_one_step")
            .unwrap()["outputSchema"]["anyOf"][0]["properties"].as_object().unwrap().clone();
        let actual = one_step["result"]["structuredContent"].as_object().unwrap();
        assert!(actual.keys().all(|key| declared.contains_key(key)));
        assert_eq!(actual["owner_validate_only"], "required_not_run");
        assert_eq!(actual["execution"], "not_started");
    }

    #[test]
    fn saved_execution_tool_advertises_nested_dto_fields() {
        let tools = mcp_site_architect_tools();
        let inspect = tools["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "site_architect_inspect").unwrap();
        let schema = &inspect["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["$defs"]["OperationNode"]["additionalProperties"], false);
        assert_eq!(schema["$defs"]["OperationNode"]["properties"]["inputs"]["type"], "object");
        assert_eq!(schema["$defs"]["OwnerResultV1"]["properties"]["receipt_bytes"]["items"]["type"], "integer");
    }

    #[test]
    fn individual_operation_tools_advertise_their_actual_typed_result_dtos() {
        let advertised = mcp_site_architect_tools();
        let tools = advertised["tools"].as_array().unwrap();
        for name in ["site_architect_tools", "site_architect_operation", "site_architect_one_step", "site_architect_run_status"] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            let schema = &tool["outputSchema"];
            assert_eq!(schema["type"], "object");
            let variants = schema["anyOf"].as_array().expect("success/error variants");
            assert_eq!(
                variants.len(),
                if matches!(name, "site_architect_operation" | "site_architect_tools") { 3 } else { 2 },
                "{name}"
            );
            assert!(schema.get("$defs").is_none(), "{name} must have no dangling $refs");
            assert_eq!(variants[0]["type"], "object");
            assert_eq!(variants[0]["additionalProperties"], false);
            if name == "site_architect_operation" {
                assert_eq!(variants[1]["properties"]["status"]["type"], "string");
                assert!(variants[1]["properties"]["proposed_ports"].is_object());
            }
            if name == "site_architect_tools" {
                for key in ["selection", "targets", "tasks", "related_contracts", "proposals", "execution",
                            "final_count", "final_operations", "resolution"] {
                    assert!(variants[1]["properties"][key].is_object(), "{key}");
                }
            }
            let error_variant = variants.last().unwrap();
            assert_eq!(error_variant["type"], "object");
            assert_eq!(error_variant["additionalProperties"], false);
            assert_eq!(error_variant["properties"]["code"]["type"], "string");
            assert_eq!(error_variant["properties"]["next_action"]["type"], "string");
        }
        let one_step = tools.iter().find(|tool| tool["name"] == "site_architect_one_step").unwrap();
        let schema = &one_step["outputSchema"];
        assert_eq!(schema["anyOf"][0]["properties"]["preview"]["type"], "object");
        let unknown = tool_call("site_architect_operation", json!({
            "operation":{"id":"uninstalled.op","revision":1}
        }));
        assert_eq!(unknown["result"]["isError"], true);
        let error_fields = &tools.iter()
            .find(|tool| tool["name"] == "site_architect_operation")
            .unwrap()["outputSchema"]["anyOf"][2]["properties"];
        assert!(unknown["result"]["structuredContent"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| error_fields.get(key).is_some()));
    }

    fn catalog() -> seo_application::site_architect::SiteArchitectCatalog {
        let registry = seo_application::operation_adapter::semantic_extraction_registry().unwrap();
        let mut catalog = seo_application::site_architect::installed_semantic_operation_catalog(
            registry.catalog().clone(),
        )
        .unwrap();
        // Exercise the exact native catalog installation path, without
        // mutating the shared Temporal catalog environment in parallel tests.
        site_architect_install_trusted_bundle(&mut catalog, None).unwrap();
        catalog
    }

    #[test]
    fn mcp_lists_structural_local_owner_pins_without_claiming_admission() {
        let available = tool_call("site_architect_tools", json!({}));
        assert_eq!(available["result"]["isError"], false);
        let operations = available["result"]["structuredContent"]["operations"]
            .as_array()
            .unwrap();
        let local = seo_application::operation_adapter::semantic_extraction_registry().unwrap();
        assert_eq!(operations.len(), local.catalog().contracts().count());
        for operation in operations {
            let schema = &operation["owner_schema"];
            assert_eq!(schema["schema_revision"], 3);
            assert_eq!(schema["verification"], "structurally_valid_only");
            assert!(schema.get("build_id").is_none());
            assert_eq!(schema["route_declared"], false);
            assert_eq!(schema["input_ports"], 1);
            assert_eq!(schema["output_ports"], 1);
        }
        assert_eq!(
            available["result"]["structuredContent"]["launch_readiness"]["mcp_start_exposed"],
            false
        );

        let selected = tool_call("site_architect_operation", json!({
            "operation":{"id":"semantic.entity_spans","revision":1}
        }));
        assert_eq!(selected["result"]["isError"], false);
        let details = &selected["result"]["structuredContent"]["owner_schema_detail"];
        assert_eq!(details["summary"]["verification"], "structurally_valid_only");
        assert!(details["inputs"]["input"]["json_schema"].is_object());
        assert!(details["outputs"]["output"]["json_schema"].is_object());
        assert_eq!(
            selected["result"]["structuredContent"]["owner_validate_only"],
            "required_not_run"
        );
        assert_eq!(
            selected["result"]["structuredContent"]["execution"],
            "not_started"
        );
    }

    fn tool_call(name: &str, arguments: Value) -> Value {
        mcp_site_architect_message(
            json!({
                "jsonrpc":"2.0", "id":9, "method":"tools/call",
                "params":{"name":name,"arguments":arguments}
            }),
            &catalog(),
        )
        .unwrap()
    }

    fn forged_saved_execution() -> Value {
        json!({
            "plan":{
                "schema_revision":2,
                "scope":{"tenant_id":"tenant","run_id":"forged-run"},
                "allowed_effects":[],
                "external_artifacts":{},
                "pinned_contracts":[],
                "nodes":[],
                "hash":"forged-hash"
            },
            "receipt":{
                "plan_hash":"forged-hash",
                "order":[],
                "artifacts":{},
                "produced_evidence":{},
                "owner_results":{}
            }
        })
    }

    #[test]
    fn supplied_source_preview_has_no_capture_authority() {
        let page = mcp_plan_preview_page();
        let tool = &page["tools"][1];
        assert_eq!(tool["name"], source_preview::TOOL);
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let args = json!({
            "scope":{"tenant_id":"demo","site_key":"example","topic_key":"guides"},
            "source_url":"https://example.org/article", "observed_at_utc_seconds":123,
            "html":"<main><p>Article</p></main><footer>Menu</footer>"
        });
        let preview = |input| tool_call(source_preview::TOOL, input)["result"].clone();
        let result = preview(args.clone());
        assert_eq!(result["isError"], false, "{result}");
        let report = &result["structuredContent"];
        assert_eq!(report["source_authenticated"], false);
        assert_eq!(report["write_started"], false);
        let material: truth_domain::authored_source::AuthoredSourceImportV1 =
            serde_json::from_value(report["import_input"].clone()).unwrap();
        material.validate_authored_input("demo").unwrap();
        assert_eq!(material.text, "Article");
        assert_eq!(report["import_input"]["origin"], "supplied_document");
        assert_eq!(report["import_input"]["permission"], "internal_research");
        let mut newer = args.clone();
        newer["html"] = json!("<main>Article</main>");
        let other = preview(newer);
        assert_eq!(report["summary"], other["structuredContent"]["summary"]);
        assert_ne!(report["html_hash"], other["structuredContent"]["html_hash"]);
        for (field, value, code) in [
            ("path", json!("/tmp/example"), "invalid_tool_arguments"),
            ("source_url", json!("https://user:pass@example.org"), "source.invalid_url"),
            ("observed_at_utc_seconds", json!(0), "source.invalid_observation_time"),
            ("html", json!("<main>1</main><main>2</main>"), "source.ambiguous_article"),
            ("html", json!("<script>1</script>"), "source.no_article_text"),
            ("html", json!("a".repeat(2 * 1024 * 1024 + 1)), "source.html_too_large"),
        ] {
            let mut input = args.clone();
            input[field] = value;
            let response = preview(input);
            assert_eq!(response["isError"], true);
            assert_eq!(response["structuredContent"]["code"], code);
            assert!(!response.to_string().contains("user:pass"));
        }
    }

    #[test]
    fn plan_preview_is_discoverable_and_never_opens_paths_or_starts_workflows() {
        let first = mcp_site_architect_tools();
        let list = |cursor: Value| mcp_site_architect_message(
            json!({"jsonrpc":"2.0","id":9,"method":"tools/list","params":{"cursor":cursor}}),
            &catalog(),
        ).unwrap();
        let page = list(first["nextCursor"].clone());
        let tool = &page["result"]["tools"][0];
        assert_eq!(tool["name"], PLAN_PREVIEW_TOOL);
        for field in ["visa_type", "country_code", "applicant_profile", "VisaPlanningScopeV1"] {
            assert!(!tool.to_string().contains(field), "unexpected field {field}");
        }
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert!(tool["inputSchema"]["properties"]["edits"].is_object());
        assert!(tool["outputSchema"]["anyOf"].is_array());
        assert!(page["result"].get("nextCursor").is_none());
        assert!(page["result"].to_string().len() < 40 * 1024);
        assert_eq!(list(json!("unknown"))["error"]["code"], -32602);
        let mut args = json!({
            "current":{"scope":{"market":"global","locale":"en","site_key":"example","topic_key":"guides"},
                "tree":{"keyword_clusters":[],"page_nodes":[],"page_blueprints":[],"cannibalization_conflicts":[]},
                "links":{"links":[]},"published_page_keys":[]},
            "edits":{"pages":[
                {"action":"create","key":"guides","url_path":"/guides/","kind":"section","intent":"informational","menu_group":"guides"},
                {"action":"create","key":"cities","url_path":"/cities/","kind":"article","intent":"informational","menu_group":"guides",
                 "parent":{"kind":"authored","key":"guides"}}
            ],"links":[]}
        });
        let result = tool_call(PLAN_PREVIEW_TOOL, args.clone());
        assert_eq!(result["result"]["isError"], false, "{result}");
        let report = &result["result"]["structuredContent"];
        assert_eq!(report["status"], "offline_preview_only");
        assert_eq!(report["write_started"], false);
        assert_eq!(report["snapshot_verified"], false);
        assert_eq!(report["changes"]["pages"].as_array().unwrap().len(), 2);
        assert_eq!(report["changes"]["links"].as_array().unwrap().len(), 2);
        for scope in [
            json!({"market":"example","locale":"en","country_code":"US",
                "visa_type":"immigrant","applicant_profile":"standard"}),
            json!({"market":"example","locale":"en","site_key":"example",
                "topic_key":"guides","applicant_profile":"standard"}),
        ] {
            let mut input = args.clone();
            input["current"]["scope"] = scope;
            let rejected = tool_call(PLAN_PREVIEW_TOOL, input);
            assert_eq!(rejected["result"]["isError"], true);
            assert_eq!(rejected["result"]["structuredContent"]["code"], "invalid_tool_arguments");
        }
        let mut invalid = args.clone();
        invalid["current"]["scope"]["topic_key"] = json!("private-unsupported!");
        let refused = tool_call(PLAN_PREVIEW_TOOL, invalid);
        assert_eq!(refused["result"]["isError"], true);
        let failure = &refused["result"]["structuredContent"];
        assert_eq!(failure["write_started"], false);
        assert_eq!(failure["diagnostic"], json!({"code":"planning.invalid_scope","item_index":null}));
        assert_eq!(failure["next_action"], "check_current_scope");
        assert!(!refused.to_string().contains("private-unsupported"));
        let mut missing = args.clone();
        missing["edits"]["links"] = json!([{
            "action":"add","from":{"kind":"authored","key":"cities"},
            "to":{"kind":"authored","key":"missing-private-key"}
        }]);
        let refused = tool_call(PLAN_PREVIEW_TOOL, missing);
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(refused["result"]["structuredContent"]["write_started"], false);
        assert_eq!(refused["result"]["structuredContent"]["diagnostic"],
            json!({"code":"planning.unknown_link_page","item_index":0}));
        assert!(!refused.to_string().contains("missing-private-key"));
        assert_eq!(tool_call(PLAN_PREVIEW_TOOL, args.clone())["result"]["structuredContent"], *report);
        args["edits"]["pages"][1]["url_path"] = json!("private-value");
        let rejected = tool_call(PLAN_PREVIEW_TOOL, args.clone());
        assert_eq!(rejected["result"]["isError"], true);
        assert_eq!(rejected["result"]["structuredContent"]["diagnostic"],
            json!({"code":"planning.invalid_path","item_index":1}));
        assert!(!rejected.to_string().contains("private-value"));
        args["current_file"] = json!("/private-path");
        let invalid = tool_call(PLAN_PREVIEW_TOOL, args);
        assert_eq!(invalid["result"]["structuredContent"]["code"], "invalid_tool_arguments");
        assert!(!invalid.to_string().contains("private-path"));
    }

    #[test]
    fn five_page_preview_reuses_navigation_and_recovers_after_a_link_error() {
        let current: Value = serde_json::from_str(include_str!(
            "../../../../../../docs/site_plan_snapshot_v1.json"
        )).unwrap();
        let edits: Value = serde_json::from_str(include_str!(
            "../../../../../../docs/site_plan_five_pages_v1.json"
        )).unwrap();
        let mut args = json!({"current":current,"edits":edits});
        let preview = |input: &Value| {
            tool_call(PLAN_PREVIEW_TOOL, input.clone())["result"]["structuredContent"].clone()
        };
        let report = preview(&args);
        assert_eq!(report["write_started"], false);
        let changes = &report["changes"];
        assert_eq!(changes["pages"].as_array().unwrap().len(), 5);
        assert_eq!(changes["orphan_page_keys"], json!([]));
        assert_eq!(changes["conflict_keys"], json!([]));
        let links = changes["links"].as_array().unwrap();
        assert_eq!(links.len(), 10);
        assert_eq!(links.iter().filter(|link| link["after"]["required"] == true).count(), 8);
        for source in ["/services/consulting/", "/services/support/"] {
            assert!(links.iter().any(|link| {
                let after = &link["after"];
                after["from_path"] == source && after["to_path"] == "/contact/"
                    && after["role"] == "contextual" && after["required"] == false
            }));
        }
        args["edits"]["links"][1]["to"]["key"] = json!("support");
        let rejected = preview(&args);
        assert_eq!(rejected["diagnostic"], json!({"code":"planning.invalid_link","item_index":1}));
        assert_eq!(rejected["write_started"], false);
        args["edits"]["links"][1]["to"]["key"] = json!("contact");
        assert_eq!(preview(&args), report);
    }

    #[test]
    fn mcp_initialization_and_catalog_are_protocol_clean() {
        let lines = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"site_architect_tools\",\"arguments\":{}}}\n"
        );
        let mut output = Vec::new();
        serve_site_architect_mcp(std::io::Cursor::new(lines), &mut output, &catalog()).unwrap();
        let replies: Vec<Value> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], SITE_ARCHITECT_PRODUCT_NAME);
        assert_eq!(replies[0]["result"]["serverInfo"]["version"], SITE_ARCHITECT_PRODUCT_VERSION);
        assert_eq!(
            replies[0]["result"]["capabilities"]["tools"]["listChanged"],
            false
        );
        assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 16);
        assert!(replies[1]["result"]["tools"].as_array().unwrap().iter().all(|tool| {
            tool["name"].as_str().is_some_and(|name| name.starts_with("site_architect_"))
        }));
        let catalog_bytes = replies[1]["result"].to_string().len();
        // Root fields are generated from Rust DTOs. The bounded per-step
        // state/failure enum is exposed in full, while deep receipts remain
        // compact. The full site plan schema is on the following page.
        // Keep the 40 KiB catalog regression budget; transport caps stay unchanged.
        assert!(catalog_bytes < 40 * 1024, "tools/list is {catalog_bytes} bytes");
        for name in [
            "site_architect_operation",
            "site_architect_one_step",
            "site_architect_prepare_step",
            "site_architect_run_status",
            "site_architect_read_demand",
            "site_architect_connections",
            "site_architect_inspect",
            "site_architect_compare_results",
            "site_architect_evidence",
        ] {
            assert!(replies[1]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name));
        }
        assert_eq!(
            replies[2]["result"]["structuredContent"]["operations"]
                .as_array()
                .unwrap()
                .len(),
            seo_application::operation_adapter::semantic_extraction_registry()
                .unwrap()
                .catalog()
                .contracts()
                .count()
        );
        let readiness = &replies[2]["result"]["structuredContent"]["launch_readiness"];
        let report = &replies[2]["result"]["structuredContent"];
        assert!(report["operations"].as_array().unwrap().iter().all(|operation| {
            let readiness = &operation["execution_readiness"];
            matches!(
                readiness["next_action_code"].as_str(),
                Some("bind_typed_source")
                    | Some("install_parameter_schema")
                    | Some("obtain_independent_owner_validation")
                    | Some("verify_independent_runtime_admission")
            ) && readiness["status"] == "catalog_preview_only"
                && readiness["next_action"].as_str().is_some_and(|text| !text.is_empty())
        }));
        assert!(report["matrix"]["actions"].as_array().unwrap().iter().all(|action| {
            let status = action["status"].as_str();
            let next = action["next_action_code"].as_str();
            matches!(
                (status, next),
                (Some("planned"), Some("implement_owner_dto"))
                    | (Some("source_declared"), Some("install_trusted_owner_contract"))
                    | (Some("installed_contract"), Some("inspect_installed_operation"))
            )
        }));
        assert_eq!(
            readiness["counts"]["installed_versioned_operations"],
            report["operations"].as_array().unwrap().len()
        );
        assert_eq!(readiness["counts"]["user_start_verified_by_this_adapter"], 0);
        assert_eq!(readiness["mcp_start_exposed"], false);
        assert_eq!(
            readiness["one_step_launch_request"]["status"],
            "blocked_authenticated_start_gateway_not_configured"
        );
        assert_eq!(
            readiness["one_step_launch_request"]["mutating_temporal_start"],
            false
        );
        assert_eq!(
            readiness["launch_gates"]["budget_and_one_use_grant"],
            "not_proven_here"
        );
        assert_eq!(replies[2]["result"]["isError"], false);
    }

    #[test]
    fn mcp_connections_stays_a_non_executable_hint() {
        let draft = tool_call(
            "site_architect_new",
            json!({"tenant_id":"tenant","run_id":"draft"}),
        );
        let recipe = draft["result"]["structuredContent"]["recipe"].clone();
        let hint = tool_call("site_architect_connections", json!({"recipe":recipe}));
        assert_eq!(hint["result"]["isError"], false);
        assert_eq!(
            hint["result"]["structuredContent"]["status"],
            "schema_candidates_only"
        );
        assert_eq!(
            hint["result"]["structuredContent"]["execution"],
            "not_started"
        );
        assert!(hint["result"]["structuredContent"]["ports"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn mcp_operation_reports_exact_installed_metadata_without_execution() {
        let response = tool_call(
            "site_architect_operation",
            json!({
                "operation":{"id":"semantic.entity_spans","revision":1},
                "parameters":{}
            }),
        );
        let result = &response["result"]["structuredContent"];
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(result["status"], "registered_operation_inspection_only");
        assert_eq!(result["tool"]["operation"]["id"], "semantic.entity_spans");
        assert_eq!(result["execution"], "not_started");
        assert_eq!(result["provider_connectivity"], "not_checked");
        assert_eq!(result["checked_parameters"]["verification"], "typed_local");
        assert_eq!(result["authoring_stage"], "local_parameters_checked");
        assert_eq!(result["execution_readiness"]["next_action_code"], "bind_typed_source");
        assert_eq!(
            result["next_action"],
            result["execution_readiness"]["next_action"]
        );

        let unknown = tool_call(
            "site_architect_operation",
            json!({
                "operation":{"id":"unregistered_secret-SENTINEL","revision":99},
                "parameters":{}
            }),
        );
        assert_eq!(
            unknown["result"]["structuredContent"]["code"],
            "operation_unavailable"
        );
        assert_eq!(unknown["result"]["isError"], true);
        assert!(!unknown.to_string().contains("unregistered_secret-SENTINEL"));
    }

    #[test]
    fn guide_traverses_tasks_and_keeps_research_separate_from_permissions() {
        let read = |key| {
            let response = tool_call("site_architect_tools", json!({"guide":key}));
            assert_eq!(response["result"]["isError"], false, "{key}");
            let report = &response["result"]["structuredContent"];
            assert_eq!(report["status"], "product_review_only");
            assert_eq!(report["execution"], "not_started");
            assert!(report.get("launch_readiness").is_none());
            report.clone()
        };
        let index = read("tasks");
        assert!(index["tasks"]["U01"]["name"].is_string());
        assert!(index["related_contracts"].as_array().unwrap().is_empty());
        let task = read("U01");
        assert!(task["targets"]["S01"]["acceptance"].is_string());
        assert!(task["targets"].get("P09").is_none());
        let source = read("S01");
        assert_eq!(source["related_contracts"][0]["operation"]["id"], "site.project.commit");
        assert!(source["related_contracts"][0]["installed_owner"].is_null());
        let extraction = read("K04");
        let span = extraction["related_contracts"].as_array().unwrap().iter()
            .find(|row| row["operation"]["id"] == "semantic.entity_spans").unwrap();
        assert!(span["installed_owner"].is_string());
        assert_eq!(span["review"]["number"], 9);
        assert!(span["review"]["user"].is_string());
        assert!(span["review"]["check"].is_string());
        assert!(extraction["proposals"]["A5"].is_object());
        let missing = read("P11");
        assert_eq!(missing["targets"]["P11"]["gap"], true);
        assert_eq!(missing["resolution"]["basis"], "coupled");
        let commit = &missing["final_operations"]["publishing.release.finalize@1"];
        assert_eq!(commit["owner"], "postgres_store");
        assert_eq!(commit["effect"], "W");
        assert_eq!(commit["readback"], json!(["P12"]));
        assert_eq!(commit["sources"], json!(["publishing.release.verify_astro@1"]));
        assert_eq!(missing["final_count"], 143);
        let design = read("D03");
        let resolve = &design["final_operations"]["design.site_spec.resolve@1"];
        assert_eq!(resolve["effect"], "R");
        assert_eq!(resolve["sources"], json!(["design.site_spec.read@1"]));
        let plan = read("L03");
        let upload = &plan["final_operations"]["planning.site_plan.upload@1"];
        assert_eq!(upload["authority"], "plan.commit");
        assert_eq!(upload["readback"], json!(["L04"]));
        assert_eq!(read("M12")["resolution"]["basis"], "control_plane");
        assert_eq!(read("Q05")["final_operations"]["quality.findings.compare@1"]["effect"], "P");
        assert!(task["final_operations"].as_object().unwrap().is_empty());
        assert!(task["targets"]["S01"].get("operations").is_none());
        assert!(missing["related_contracts"].as_array().unwrap().is_empty());
        assert_eq!(read("P10")["related_contracts"][0]["operation"]["id"],
                   "publishing.release.verify_astro");
        for bad in [json!({"guide":"U99"}), json!({"guide":null}), json!({"guide":true}),
                    json!({"guide":"U01","start":true}), json!({"secret":"SENTINEL"}),
                    json!({"guide":"SENTINEL"})] {
            let response = tool_call("site_architect_tools", bad);
            assert_eq!(response["result"]["isError"], true);
            assert!(!response.to_string().contains("SENTINEL"));
        }
    }

    #[test]
    fn mcp_inspects_all_known_actions_without_promoting_uninstalled_contracts() {
        let tools = tool_call("site_architect_tools", json!({}));
        let actions = tools["result"]["structuredContent"]["matrix"]["actions"]
            .as_array().unwrap();
        let manifest: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json"
        )))
        .unwrap();
        let expected = manifest["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["operations"].as_array().unwrap())
            .map(|operation| operation.as_str().unwrap().to_owned())
            .collect::<std::collections::BTreeSet<_>>();
        let actual = actions
            .iter()
            .map(|action| {
                format!(
                    "{}@{}",
                    action["operation"]["id"].as_str().unwrap(),
                    action["operation"]["revision"].as_u64().unwrap()
                )
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(actions.len(), actual.len());
        assert_eq!(actual, expected);
        let mut counts = [0_usize; 3];
        for action in actions {
            let selected = tool_call("site_architect_operation", json!({
                "operation": action["operation"]
            }));
            assert_eq!(selected["result"]["isError"], false, "{action}");
            let result = &selected["result"]["structuredContent"];
            match action["status"].as_str().unwrap() {
                "planned" => {
                    counts[0] += 1;
                    assert_eq!(result["status"], "not_ready");
                    assert_eq!(result["contract_status"], "planned");
                    assert!(result["proposed_ports"].is_object());
                    assert!(result.get("declaration").is_none());
                }
                "source_declared" => {
                    counts[1] += 1;
                    assert_eq!(result["status"], "not_ready");
                    assert_eq!(result["contract_status"], "source_declared");
                    assert!(result["declaration"].is_string());
                    assert!(result.get("proposed_ports").is_none());
                }
                "installed_contract" => {
                    counts[2] += 1;
                    assert_eq!(result["status"], "registered_operation_inspection_only");
                    assert_eq!(result["execution_readiness"]["user_start_verified"], false);
                    continue;
                }
                other => panic!("unexpected trusted matrix status: {other}"),
            }
            assert_eq!(result["operation"], action["operation"]);
            assert_eq!(result["parameter_validation"], "not_performed");
            assert_eq!(result["owner_validate_only"], "not_available");
            assert_eq!(result["installed_runtime_owner_route"], "not_verified");
            assert_eq!(result["user_start_verified"], false);
            assert_eq!(result["group_execution_verified"], false);
            assert_eq!(result["execution"], "not_started");
        }
        // Derive local inspection coverage from the real compiled owner catalog.
        // All negative readiness assertions above remain mandatory.
        let declared = manifest["declared_rust_contracts"].as_object().unwrap().len();
        let local = seo_application::operation_adapter::semantic_extraction_registry().unwrap();
        let installed = local.catalog().contracts().count();
        assert_eq!(counts, [actions.len() - declared, declared - installed, installed]);

        for id in [
            "web.public_page.fetch",
            "acquisition.pdf.parse",
            "publishing.rebuild_impact.detect",
        ] {
            let invalid = tool_call("site_architect_operation", json!({
                "operation":{"id":id,"revision":1},
                "parameters":{"secret":"PRIVATE-SENTINEL"}
            }));
            assert_eq!(invalid["result"]["isError"], true);
            assert_eq!(
                invalid["result"]["structuredContent"]["code"],
                "operation_parameters_unavailable"
            );
            assert!(!invalid.to_string().contains("PRIVATE-SENTINEL"));
        }

        let wrong_revision = tool_call("site_architect_operation", json!({
            "operation":{"id":"web.public_page.fetch","revision":99}
        }));
        assert_eq!(wrong_revision["result"]["isError"], true);
        assert_eq!(
            wrong_revision["result"]["structuredContent"]["code"],
            "operation_unavailable"
        );
    }

    #[test]
    fn mcp_prepare_step_uses_installed_contract_and_leaves_every_source_unbound() {
        let response = tool_call(
            "site_architect_prepare_step",
            json!({
                "tenant_id":"lab",
                "run_id":"study-1",
                "step_id":"extract",
                "operation":{"id":"semantic.entity_spans","revision":1}
            }),
        );
        assert_eq!(response["result"]["isError"], false);
        let prepared = &response["result"]["structuredContent"];
        assert_eq!(prepared["status"], "draft_input_bindings_required");
        assert_eq!(prepared["recipe"]["schema_revision"], 2);
        assert_eq!(prepared["recipe"]["steps"][0]["id"], "extract");
        assert_eq!(prepared["recipe"]["steps"][0]["operation"]["id"], "semantic.entity_spans");
        assert_eq!(prepared["recipe"]["steps"][0]["inputs"], json!({}));
        assert_eq!(prepared["recipe"]["steps"][0]["parameters"], json!({}));
        assert_eq!(prepared["recipe"]["sources"], json!({}));
        let bindings = prepared["required_input_bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["port"], "input");
        assert_eq!(bindings[0]["schema"]["id"], "semantic.entity_span_input");
        assert_eq!(bindings[0]["binding"], "unbound");
        assert_eq!(bindings[0]["owner_dto_validation"], "required_not_run");
        assert_eq!(bindings[0]["source_authentication"], "not_checked");
        assert_eq!(prepared["executable_owner"], "not_verified");
        assert_eq!(prepared["operator_admission"], "not_issued");
        assert_eq!(prepared["execution"], "not_started");

        let unbound = tool_call("site_architect_one_step", json!({
            "recipe":prepared["recipe"]
        }));
        assert_eq!(unbound["result"]["isError"], true,
            "a prepared draft is not an executable plan without actual input bindings");
    }

    #[test]
    fn mcp_prepare_step_rejects_uninstalled_routes_and_forged_authority() {
        let normal = json!({
            "tenant_id":"lab", "run_id":"draft", "step_id":"s1",
            "operation":{"id":"semantic.entity_spans","revision":1}
        });
        let mut unknown = normal.clone();
        unknown["operation"]["id"] = json!("uninstalled-SECRET-SENTINEL");
        let result = tool_call("site_architect_prepare_step", unknown);
        assert_eq!(result["result"]["isError"], true);
        assert_eq!(result["result"]["structuredContent"]["code"], "operation_unavailable");
        assert!(!result.to_string().contains("SECRET-SENTINEL"));

        for (key, value) in [
            ("task_queue", json!("private-worker-SENTINEL")),
            ("parameters", json!({"bearer_token":"SECRET-SENTINEL"})),
            ("operator_admission", json!("forged")),
        ] {
            let mut forged = normal.clone();
            forged[key] = value;
            let denied = tool_call("site_architect_prepare_step", forged);
            assert_eq!(denied["result"]["isError"], true, "{key}");
            assert_eq!(denied["result"]["structuredContent"]["code"], "invalid_tool_arguments");
            assert!(!denied.to_string().contains("SENTINEL"));
        }
        let mut invalid_step = normal;
        invalid_step["step_id"] = json!("private/SENTINEL");
        let denied = tool_call("site_architect_prepare_step", invalid_step);
        assert_eq!(denied["result"]["isError"], true);
        assert!(!denied.to_string().contains("SENTINEL"));
    }

    #[test]
    fn mcp_one_step_is_a_native_dag_check_not_a_hidden_runner() {
        let recipe = json!({
            "schema_revision":2,
            "scope":{"tenant_id":"lab","run_id":"test-single"},
            "sources":{"mentions":{"schema":{"id":"semantic.entity_span_input","revision":1},"provenance":"unverified:test"}},
            "steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},
                "inputs":{"input":{"source":"external","artifact":"mentions"}},"parameters":{}}]
        });
        let checked = tool_call("site_architect_one_step", json!({"recipe":recipe.clone()}));
        let report = &checked["result"]["structuredContent"];
        assert_eq!(checked["result"]["isError"], false);
        assert_eq!(report["status"], "single_step_preview_only");
        assert_eq!(report["execution"], "not_started");
        assert_eq!(report["owner_validate_only"], "required_not_run");
        assert_eq!(report["operator_admission"], "not_issued");
        assert_eq!(report["user_start_admission"], "not_available_in_read_only_adapter");
        assert_eq!(report["batch_execution"], "not_started");
        assert_eq!(report["temporal_history_attestation"], "not_checked");

        let mut empty = recipe.clone();
        empty["steps"] = json!([]);
        let rejected = tool_call("site_architect_one_step", json!({"recipe":empty}));
        assert_eq!(rejected["result"]["isError"], true);
        assert_eq!(
            rejected["result"]["structuredContent"]["code"],
            "one_step_required"
        );

        let mut secret_settings = recipe;
        secret_settings["steps"][0]["parameters"] =
            json!({"provider_token":"SENTINEL-PRIVATE-KEY"});
        let bad = tool_call("site_architect_one_step", json!({"recipe":secret_settings}));
        assert_eq!(bad["result"]["isError"], true);
        assert!(!bad.to_string().contains("SENTINEL-PRIVATE-KEY"));
    }

    #[test]
    fn mcp_one_step_rejects_forged_authority_and_does_not_shadow_remote_run_one() {
        assert!(mcp_site_architect_tools()["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["name"] != "site_architect_run_one"));
        let recipe = json!({
            "schema_revision":2,
            "scope":{"tenant_id":"caller-supplied-is-not-an-acl","run_id":"one-step"},
            "sources":{"mentions":{"schema":{"id":"semantic.entity_span_input","revision":1},"provenance":"unverified:test"}},
            "steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},
                "inputs":{"input":{"source":"external","artifact":"mentions"}},"parameters":{}}]
        });

        let response = tool_call("site_architect_one_step", json!({"recipe":recipe.clone()}));
        let result = &response["result"]["structuredContent"];
        assert_eq!(response["result"]["isError"], false);
        assert_eq!(result["status"], "single_step_preview_only");
        assert_eq!(result["user_start_admission"], "not_available_in_read_only_adapter");
        assert_eq!(result["operator_admission"], "not_issued");
        assert_eq!(result["execution"], "not_started");

        // None of these strings may be upgraded into authority by supplying
        // them as tool-call arguments. Reject them rather than ignore them.
        for property in [
            "principal_id", "tenant_id", "bearer_token", "grant_id", "temporal_url",
            "operator_socket_path", "source_path", "authenticated_context",
        ] {
            let mut args = json!({"recipe":recipe.clone()});
            args[property] = json!("SENTINEL-FORGED-AUTHORITY");
            let rejected = tool_call("site_architect_one_step", args);
            assert_eq!(rejected["result"]["isError"], true);
            assert_eq!(
                rejected["result"]["structuredContent"]["code"],
                "invalid_tool_arguments",
                "{property} must never be interpreted as authority"
            );
            assert!(!rejected.to_string().contains("SENTINEL-FORGED-AUTHORITY"));
        }

        let mut no_steps = recipe.clone();
        no_steps["steps"] = json!([]);
        let zero = tool_call("site_architect_one_step", json!({"recipe":no_steps}));
        assert_eq!(zero["result"]["structuredContent"]["code"], "one_step_required");

        let mut two_steps = recipe.clone();
        two_steps["steps"].as_array_mut().unwrap().push(recipe["steps"][0].clone());
        let two = tool_call("site_architect_one_step", json!({"recipe":two_steps}));
        assert_eq!(two["result"]["structuredContent"]["code"], "one_step_required");

        let mut token_in_settings = recipe.clone();
        token_in_settings["steps"][0]["parameters"] =
            json!({"bearer_token":"SENTINEL-PRIVATE-KEY"});
        let rejected = tool_call("site_architect_one_step", json!({"recipe":token_in_settings}));
        assert_eq!(rejected["result"]["isError"], true);
        assert!(!rejected.to_string().contains("SENTINEL-PRIVATE-KEY"));

        // The only `run_one` contract is the authenticated remote request-ID
        // tool; the local stdio adapter must not advertise a homonym.
        let unsupported = tool_call("site_architect_run_one", json!({"recipe":recipe}));
        assert_eq!(unsupported["result"]["isError"], true);
    }

    fn safe_owner_report(canonical_run_id: uuid::Uuid) -> Value {
        json!({
            "operation":"read_operation_dag_run_v2",
            "status":"temporal_completed_owner_unverified",
            "canonical_run_id":canonical_run_id,
            "parent_workflow_run_id":"134ad0e9-4673-4d94-9ff7-0d2f999ad8c9",
            "plan_hash":"a".repeat(64),
            "parent_start_sha256":"b".repeat(64),
            "step_count":1,
            "owner_result_count":1,
            "result_blake3":"c".repeat(64),
            "governance_currently_active":true,
            "temporal_history_attestation":"exact_server_parent_validation_and_effect_child_histories",
            "owner_receipt_attestation":"not_independently_verified",
            "source_authentication":"not_independently_attested",
            "next_action":"Ask separately credentialed operator for provider attestations."
        })
    }

    #[test]
    fn mcp_read_status_requires_canonical_business_uuid_and_never_accepts_paths() {
        for invalid in [
            json!({"canonical_run_id":"not-a-uuid"}),
            json!({"canonical_run_id":"00000000-0000-0000-0000-000000000000"}),
            json!({"canonical_run_id":"134AD0E9-4673-4D94-9FF7-0D2F999AD8C9"}),
            json!({"canonical_run_id":"134ad0e9-4673-4d94-9ff7-0d2f999ad8c9","socket_path":"/private/SENTINEL"}),
            json!({"canonical_run_id":"134ad0e9-4673-4d94-9ff7-0d2f999ad8c9","tenant_id":"other"}),
            json!({"run_id":"134ad0e9-4673-4d94-9ff7-0d2f999ad8c9"}),
        ] {
            let report = tool_call("site_architect_run_status", invalid);
            assert_eq!(report["result"]["isError"], true);
            assert_eq!(
                report["result"]["structuredContent"]["code"],
                "invalid_tool_arguments"
            );
            assert!(!report.to_string().contains("/private/SENTINEL"));
        }
    }

    #[test]
    fn mcp_demand_reader_rejects_authority_fields_and_invalid_pages() {
        let id = uuid::Uuid::new_v4();
        for invalid in [
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":0}}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":251}}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":17},"prepare_peer":{"site_key":"catalog","topic_key":"furniture","model":"voyage-4","dimension":"1024"}}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":1},"prepare_peer":{"site_key":"catalog","topic_key":"furniture","model":"voyage-context-4","dimension":"1024"}}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":1},"tenant_id":"other"}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":1},"command_bytes":[1]}),
            json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":1},"socket_path":"/private/SENTINEL"}),
        ] {
            let report = tool_call("site_architect_read_demand", invalid);
            assert_eq!(report["result"]["isError"], true);
            assert_eq!(report["result"]["structuredContent"]["code"], "invalid_tool_arguments");
            assert!(!report.to_string().contains("/private/SENTINEL"));
        }
        let request: seo_application::site_architect::DemandRunPageRequestV1 =
            serde_json::from_value(json!({"canonical_run_id":id,"demand_page":{"offset":0,"limit":1}})).unwrap();
        assert!(mcp_demand_read_result(b"{}", &request).is_none());
        assert!(mcp_demand_read_result(&vec![b'x'; SITE_ARCHITECT_MCP_OPERATOR_REPLY_MAX_BYTES as usize+1], &request).is_none());
    }

    #[test]
    fn mcp_read_status_only_accepts_verified_one_step_history_summary() {
        let catalog = catalog();
        let run_id = uuid::Uuid::parse_str("c37c2193-e0ed-4d79-96c7-c097a64f81e5").unwrap();
        let read = |value: &Value| {
            mcp_operator_read_result(&serde_json::to_vec(value).unwrap(), run_id, &catalog)
        };
        let (status, is_error) = read(&safe_owner_report(run_id)).unwrap();
        assert!(!is_error);
        assert_eq!(status["status"], "temporal_completed_owner_unverified");
        assert_eq!(status["owner_result_count"], 1);
        assert!(status.get("step_outcomes").is_none(),
            "a one-step parent without a trace must not invent its operation");
        assert_eq!(status["execution_control"], "read_only_no_start_or_retry");
        assert_eq!(
            status["owner_receipt_attestation"],
            "not_independently_verified"
        );
        assert_eq!(
            status["source_authentication"],
            "not_independently_attested"
        );

        let mut report = safe_owner_report(run_id);
        report["code"] = json!("success");
        assert!(read(&report).is_none());
        report = safe_owner_report(run_id);
        report["status"] = json!("provider_receipt_attested");
        assert!(read(&report).is_none());
        report = safe_owner_report(run_id);
        report["source_authentication"] = json!("authenticated");
        assert!(read(&report).is_none());
        report = safe_owner_report(run_id);
        report["canonical_run_id"] = json!("92f02cf7-a725-4209-8247-24295cc1e303");
        assert!(read(&report).is_none());
        report = safe_owner_report(run_id);
        report["untrusted_secret"] = json!("SENTINEL-PRIVATE-API-KEY");
        assert!(read(&report).is_none());
        report = safe_owner_report(run_id);
        report["step_outcomes"] = json!([{"state":"provider_verified"}]);
        assert!(read(&report).is_none(),
            "caller-supplied outcome claims are never accepted from the private transport");
    }

    #[test]
    fn mcp_read_status_renders_bounded_server_observation_without_owner_attestation() {
        let catalog = catalog();
        let run_id = uuid::Uuid::new_v4();
        let mut report = safe_owner_report(run_id);
        let read = |value: &Value| {
            mcp_operator_read_result(&serde_json::to_vec(value).unwrap(), run_id, &catalog)
        };
        report["trace_v2"] = json!({
            "schema_revision":2,
            "effect_receipt_attestation":"not_independently_verified",
            "steps":[{
                "operation":{"id":"semantic.entity_spans","revision":1},
                "input_steps":[],
                "child_workflow_id": format!("alegria-owner-operation-v2-{}", "a".repeat(64)),
                "child_run_id":uuid::Uuid::new_v4(),
                "receipt_blake3":"c".repeat(64),
                "child_phase":"server_completed_owner_unverified",
                "observed_started_unix_millis":1_700_000_000_000_i64,
                "observed_completed_unix_millis":1_700_000_000_125_i64,
                "observed_duration_millis":125,
            }]
        });
        let (decoded, is_error) = read(&report).unwrap();
        assert!(!is_error);
        assert_eq!(decoded["trace_v2"], report["trace_v2"]);
        assert_eq!(decoded["trace_v2"]["steps"][0]["observed_duration_millis"], 125);
        assert_eq!(decoded["step_outcomes"][0]["state"], "completed_owner_unverified");
        assert_eq!(decoded["step_outcomes"][0]["receipt_blake3"], "c".repeat(64));
        assert!(decoded["step_outcomes"][0].get("failure_kind").is_none());
        assert!(decoded["step_outcomes"][0].get("instance").is_none());
        assert_eq!(decoded["owner_receipt_attestation"], "not_independently_verified");
        assert_eq!(decoded["source_authentication"], "not_independently_attested");
        assert_eq!(decoded["execution_control"], "read_only_no_start_or_retry");

        let mut contradictory = report.clone();
        contradictory["trace_v2"]["steps"][0]["observed_duration_millis"] = json!(126);
        assert!(read(&contradictory).is_none());
        let mut unbounded_or_private = report.clone();
        unbounded_or_private["trace_v2"]["steps"][0]["private_payload"] =
            json!("SENTINEL-UNTRUSTED-DATA");
        assert!(read(&unbounded_or_private).is_none());
        let mut wrong_status = report;
        wrong_status["status"] = json!("temporal_running");
        wrong_status["owner_result_count"] = json!(0);
        wrong_status["result_blake3"] = Value::Null;
        wrong_status["temporal_history_attestation"] = json!("exact_server_parent_start_only");
        assert!(read(&wrong_status).is_none());
    }

    #[test]
    fn mcp_read_status_distinguishes_validation_and_execution_failure() {
        let catalog = catalog();
        let run_id = uuid::Uuid::new_v4();
        let read = |value: &Value| {
            mcp_operator_read_result(&serde_json::to_vec(value).unwrap(), run_id, &catalog)
        };
        let mut report = safe_owner_report(run_id);
        report["status"] = json!("temporal_failed");
        report["owner_result_count"] = json!(0);
        report.as_object_mut().unwrap().remove("result_blake3");
        report["temporal_history_attestation"] =
            json!("exact_server_parent_start_and_terminal_event");
        report["progress"] = json!({
            "schema_revision":1,
            "steps":[{
                "instance":"extract",
                "operation":{"id":"semantic.entity_spans","revision":1},
                "validation":{"state":"failed","event_id":12},
                "execution":{"state":"not_observed"}
            }]
        });
        let (value, error) = read(&report).unwrap();
        assert!(!error);
        assert_eq!(value["progress"], report["progress"]);
        assert_eq!(value["step_outcomes"][0]["state"], "validation_failed");
        assert_eq!(value["step_outcomes"][0]["failure_kind"], "failed");
        assert_eq!(value["step_outcomes"][0]["observed_event_id"], 12);
        assert!(value["step_outcomes"][0].get("receipt_blake3").is_none());
        assert!(value["next_action"]
            .as_str()
            .unwrap()
            .contains("validation Child"));

        report["progress"]["steps"][0]["execution"] = json!({"state":"failed","event_id":20});
        assert!(
            read(&report).is_none(),
            "execution cannot precede successful validation"
        );
        report["progress"]["steps"][0]["validation"] = json!({"state":"completed","event_id":12});
        let (value, _) = read(&report).unwrap();
        assert_eq!(value["step_outcomes"][0]["state"], "execution_failed");
        assert_eq!(value["step_outcomes"][0]["observed_event_id"], 20);
        assert!(value["next_action"]
            .as_str()
            .unwrap()
            .contains("reconcile any owner effect"));
        report["progress"]["steps"][0]["execution"]["provider_error"] = json!("private");
        assert!(
            read(&report).is_none(),
            "raw diagnostics must never cross the MCP boundary"
        );
    }

    #[test]
    fn mcp_read_status_requires_an_installed_and_ordered_trace_for_completed_dags() {
        let catalog = catalog();
        let run_id = uuid::Uuid::new_v4();
        let mut report = safe_owner_report(run_id);
        report["step_count"] = json!(2);
        report["owner_result_count"] = json!(2);
        let read = |value: &Value| {
            mcp_operator_read_result(&serde_json::to_vec(value).unwrap(), run_id, &catalog)
        };
        assert!(read(&report).is_none());
        report["trace"] = json!({
            "schema_revision": 1,
            "steps": [
                {
                    "operation": {"id":"semantic.entity_spans","revision":1},
                    "input_steps": [],
                    "child_workflow_id": format!("alegria-owner-operation-v2-{}", "a".repeat(64)),
                    "child_run_id": uuid::Uuid::new_v4(),
                    "receipt_blake3": "c".repeat(64),
                },
                {
                    "operation": {"id":"semantic.canonicalize_mentions","revision":1},
                    "input_steps": [0],
                    "child_workflow_id": format!("alegria-owner-operation-v2-{}", "b".repeat(64)),
                    "child_run_id": uuid::Uuid::new_v4(),
                    "receipt_blake3": "d".repeat(64),
                }
            ]
        });
        let (decoded, is_error) = read(&report).unwrap();
        assert!(!is_error);
        assert_eq!(decoded["trace"], report["trace"]);
        assert_eq!(decoded["step_outcomes"].as_array().unwrap().len(), 2);
        assert_eq!(decoded["step_outcomes"][1]["state"], "completed_owner_unverified");
        assert_eq!(decoded["step_outcomes"][1]["receipt_blake3"], "d".repeat(64));

        let mut v2_steps = report["trace"]["steps"].as_array().unwrap().clone();
        for step in &mut v2_steps {
            step["child_phase"] = json!("server_completed_owner_unverified");
            step["observed_started_unix_millis"] = json!(1_700_000_000_000_i64);
            step["observed_completed_unix_millis"] = json!(1_700_000_000_100_i64);
            step["observed_duration_millis"] = json!(100);
        }
        report["trace_v2"] = json!({
            "schema_revision":2,
            "effect_receipt_attestation":"not_independently_verified",
            "steps":v2_steps,
        });
        assert_eq!(read(&report).unwrap().0["trace_v2"], report["trace_v2"]);

        let mut conflicting_traces = report.clone();
        conflicting_traces["trace_v2"]["steps"][1]["receipt_blake3"] =
            json!("f".repeat(64));
        assert!(read(&conflicting_traces).is_none());

        let mut wrong = report.clone();
        wrong["trace"]["steps"][1]["input_steps"] = json!([1]);
        assert!(read(&wrong).is_none());
        let mut wrong = report.clone();
        wrong["trace"]["steps"][1]["operation"]["revision"] = json!(2);
        assert!(read(&wrong).is_none());
        let mut wrong = report.clone();
        wrong["trace"]["steps"][1]["child_run_id"] = report["trace"]["steps"][0]["child_run_id"].clone();
        assert!(read(&wrong).is_none());
        report["trace"]["steps"][1]["private_command"] = json!("private parameter");
        assert!(read(&report).is_none());
    }

    #[test]
    fn mcp_read_status_collapses_refused_missing_and_foreign_tenant() {
        let run_id = uuid::Uuid::new_v4();
        let refused = json!({
            "operation":"read_operation_dag_run_v2",
            "status":"refused",
            "code":"run_unavailable_or_untrusted",
            "next_action":"Unknown private SQL/Temporal diagnostic"
        });
        let (status, is_error) =
            mcp_operator_read_result(&serde_json::to_vec(&refused).unwrap(), run_id, &catalog()).unwrap();
        assert!(is_error);
        assert_eq!(status["code"], "operator_read_unavailable_or_untrusted");
        assert!(!status.to_string().contains("Unknown private SQL"));

        let (result, failure) =
            mcp_site_architect_run_status(json!({"canonical_run_id": run_id}), &catalog());
        assert!(failure);
        assert_eq!(result["code"], "operator_read_unavailable_or_untrusted");
        assert!(!result.to_string().contains(&run_id.to_string()));
        assert!(!result.to_string().contains("tenant_id"));
    }

    #[test]
    fn mcp_individual_operation_limits_authored_parameters_to_256_kib() {
        let too_large = tool_call(
            "site_architect_operation",
            json!({
                "operation":{"id":"semantic.entity_spans","revision":1},
                "parameters":{"untrusted_value":"x".repeat(256 * 1024)}
            }),
        );
        assert_eq!(too_large["result"]["isError"], true);
        assert_eq!(
            too_large["result"]["structuredContent"]["code"],
            "operation_settings_too_large"
        );
        assert!(too_large.to_string().len() < 2048);
    }

    #[test]
    fn mcp_all_authoring_paths_enforce_bounded_inputs_before_processing() {
        let huge = "SENTINEL-PRIVATE-JSON".repeat(28 * 1024);
        for (name, arguments) in [
            (
                "site_architect_new",
                json!({"tenant_id":"lab","run_id":huge.clone()}),
            ),
            ("site_architect_check", json!({"recipe":{"extra":huge.clone()}})),
            (
                "site_architect_diff",
                json!({"first":{"extra":huge.clone()},"second":{}}),
            ),
            (
                "site_architect_connections",
                json!({"recipe":{"extra":huge.clone()}}),
            ),
            ("site_architect_evidence", json!({"batch":{"extra":huge}})),
        ] {
            let response = tool_call(name, arguments);
            assert_eq!(response["result"]["isError"], true, "{name}");
            assert_eq!(
                response["result"]["structuredContent"]["code"], "authoring_payload_too_large",
                "{name}"
            );
            assert!(!response.to_string().contains("SENTINEL-PRIVATE-JSON"));
        }
    }

    #[test]
    fn mcp_edit_enforces_change_count_and_never_echoes_failing_step_values() {
        let draft = tool_call("site_architect_new", json!({"tenant_id":"lab","run_id":"draft"}));
        let recipe = draft["result"]["structuredContent"]["recipe"].clone();
        let changes: Vec<Value> = (0..129)
            .map(|_| json!({"action":"remove_step","step":"absent"}))
            .collect();
        let oversized = tool_call(
            "site_architect_edit",
            json!({"recipe":recipe.clone(),"changes":changes}),
        );
        assert_eq!(oversized["result"]["isError"], true);
        assert_eq!(
            oversized["result"]["structuredContent"]["code"],
            "authoring_payload_too_large"
        );

        let sensitive = "SENTINEL-PRIVATE-STEP-VALUE";
        let failed = tool_call(
            "site_architect_edit",
            json!({"recipe":recipe,"changes":[
                {"action":"remove_step","step":sensitive}
            ]}),
        );
        assert_eq!(
            failed["result"]["structuredContent"]["code"],
            "recipe_edit_rejected"
        );
        assert!(!failed.to_string().contains(sensitive));
    }

    #[test]
    fn mcp_recipe_errors_keep_typed_codes_without_leaking_author_supplied_ids() {
        let sensitive = "SENTINEL-PRIVATE-OPERATION-VALUE";
        let invalid_recipe = json!({
            "schema_revision":2,
            "scope":{"tenant_id":"tenant","run_id":"draft"},
            "sources":{},
            "steps":[{"id":"extract","operation":{"id":sensitive,"revision":1},"inputs":{}}]
        });
        for (name, arguments) in [
            ("site_architect_check", json!({"recipe":invalid_recipe.clone()})),
            ("site_architect_connections", json!({"recipe":invalid_recipe})),
        ] {
            let response = tool_call(name, arguments);
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(
                response["result"]["structuredContent"]["code"],
                "operation_unavailable"
            );
            assert!(!response.to_string().contains(sensitive));
        }
    }

    #[test]
    fn mcp_port_mismatch_reports_expected_schema_and_redacts_the_authored_source() {
        let sensitive = "SENTINEL-PRIVATE-SOURCE";
        let response = tool_call(
            "site_architect_check",
            json!({"recipe":{
                "schema_revision":2,
                "scope":{"tenant_id":"tenant","run_id":"draft"},
                "sources":{
                    "source":{"schema":{"id":sensitive,"revision":9},"provenance":sensitive}
                },
                "steps":[{
                    "id":sensitive,
                    "operation":{"id":"semantic.entity_spans","revision":1},
                    "inputs":{"input":{"source":"external","artifact":"source"}}
                }]
            }}),
        );
        assert_eq!(response["result"]["isError"], true);
        let problem = &response["result"]["structuredContent"];
        assert_eq!(problem["code"], "incompatible_ports");
        assert_eq!(
            problem["incompatible_input"],
            json!({
                "step_index":0,
                "operation":{"id":"semantic.entity_spans","revision":1},
                "port":"input",
                "expected":{"id":"semantic.entity_span_input","revision":1},
                "actual":{"source":"external","declared_revision":9,"same_type":false}
            })
        );
        assert!(!response.to_string().contains(sensitive));
    }

    #[test]
    fn mcp_scope_identifiers_are_bounded_and_do_not_echo_invalid_inputs() {
        let sensitive = "SENTINEL-PRIVATE-SCOPE".repeat(12);
        let invalid = tool_call(
            "site_architect_new",
            json!({"tenant_id":sensitive,"run_id":"draft"}),
        );
        assert_eq!(invalid["result"]["isError"], true);
        assert_eq!(
            invalid["result"]["structuredContent"]["code"],
            "invalid_tool_arguments"
        );
        assert!(!invalid.to_string().contains("SENTINEL-PRIVATE-SCOPE"));
    }

    fn evidence_observation(id: &str, kind: &str, origin: &str, document: &str) -> Value {
        let excerpt = format!("synthetic evidence for {id}");
        json!({
            "observation_id":id,"need_key":"price-clarity",
            "asserted_need":"Know final price", "context":"Synthetic test evidence",
            "excerpt":excerpt, "excerpt_hash":primitives::hash::blake3_hex(excerpt.as_bytes()),
            "source":{
                "source_id":id, "tenant_id":"tenant-a", "source_run_id":"source-fixture",
                "retrieval_channel":"synthetic-test", "representation":kind,
                "primary_origin_id":origin,"primary_document_id":document,
                "provenance_locator":format!("synthetic://test/{id}"),
                "document_payload_hash":primitives::hash::blake3_hex(document.as_bytes())
            }
        })
    }

    #[test]
    fn mcp_need_evidence_never_claims_attested_source_or_site_outcome() {
        let batch = json!({
            "schema_revision":1,
            "scope":{"tenant_id":"tenant-a","run_id":"research-one"},
            "observations":[
                evidence_observation("serp-a", "search_snippet", "origin-a", "doc-a"),
                evidence_observation("page-a", "primary_document", "origin-a", "doc-a")
            ],
            "hypotheses":[{"need_key":"price-clarity","proposed_site_change":"Show full pricing","expected_benefit":"Clearer comparison"}]
        });
        let preview = tool_call("site_architect_evidence", json!({"batch":batch}));
        assert_eq!(preview["result"]["isError"], false);
        assert_eq!(
            preview["result"]["structuredContent"]["status"],
            "structural_only_unattested"
        );
        assert_eq!(
            preview["result"]["structuredContent"]["assessments"][0]["status"],
            "insufficient_evidence"
        );
        assert_eq!(
            preview["result"]["structuredContent"]["assessments"][0]["source_authentication"],
            "not_checked"
        );
        assert!(!preview
            .to_string()
            .contains("synthetic evidence for page-a"));
    }

    #[test]
    fn mcp_edit_never_marks_pending_remote_owner_validation_as_validated() {
        assert_eq!(
            mcp_edit_preview_status("valid_preview_only"),
            "draft_validated"
        );
        assert_eq!(
            mcp_edit_preview_status("pending_owner_parameter_validation"),
            "draft_pending_owner_parameter_validation"
        );
        assert_eq!(
            mcp_edit_preview_status("unknown_future_owner_state"),
            "draft_unverified"
        );
    }

    #[test]
    fn mcp_receipt_rejects_forgery_without_claiming_temporal_attestation() {
        let saved = forged_saved_execution();
        let inspected = tool_call("site_architect_inspect", saved.clone());
        assert_eq!(inspected["result"]["isError"], true);
        assert_eq!(
            inspected["result"]["structuredContent"]["code"],
            "saved_plan_invalid"
        );

        let compared = tool_call(
            "site_architect_compare_results",
            json!({"first":saved,"second":forged_saved_execution()}),
        );
        assert_eq!(compared["result"]["isError"], true);
        assert_eq!(
            compared["result"]["structuredContent"]["code"],
            "saved_plan_invalid"
        );
        assert!(!compared
            .to_string()
            .contains("same_source_bytes_structural_result_comparison"));
    }

    #[test]
    fn mcp_receipt_arguments_reject_paths_unknown_fields_and_secret_reflection() {
        for name in ["site_architect_inspect", "site_architect_compare_results"] {
            let path = tool_call(
                name,
                json!({"plan_file":"/etc/shadow","receipt_file":"/private/input"}),
            );
            assert_eq!(
                path["result"]["structuredContent"]["code"],
                "invalid_tool_arguments"
            );
            assert!(!path.to_string().contains("/etc/shadow"));

            let mut forged = forged_saved_execution();
            forged["secret_from_untrusted_client"] = json!("SENTINEL-CREDENTIAL-DO-NOT-LOG");
            let invalid = if name == "site_architect_inspect" {
                tool_call(name, forged)
            } else {
                tool_call(
                    name,
                    json!({"first":forged,"second":forged_saved_execution()}),
                )
            };
            assert_eq!(invalid["result"]["isError"], true);
            assert_eq!(
                invalid["result"]["structuredContent"]["code"],
                "invalid_tool_arguments"
            );
            assert!(!invalid
                .to_string()
                .contains("SENTINEL-CREDENTIAL-DO-NOT-LOG"));
        }
    }

    #[test]
    fn mcp_edit_returns_draft_and_real_validation_errors() {
        let new = mcp_site_architect_message(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"site_architect_new","arguments":{"tenant_id":"lab","run_id":"test"}}}),
            &catalog(),
        )
        .unwrap();
        let recipe = new["result"]["structuredContent"]["recipe"].clone();
        assert_eq!(recipe["steps"].as_array().unwrap().len(), 0);
        let edit = mcp_site_architect_message(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"site_architect_edit","arguments":{"recipe":recipe,"changes":[
                {"action":"add_step","step":{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{}}}
            ]}}}), &catalog()).unwrap();
        assert_eq!(
            edit["result"]["structuredContent"]["status"],
            "draft_needs_changes"
        );
        assert_eq!(
            edit["result"]["structuredContent"]["recipe"]["steps"][0]["id"],
            "extract"
        );
        assert_eq!(edit["result"]["isError"], false);
        let invalid = mcp_site_architect_message(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"site_architect_edit","arguments":{"recipe":edit["result"]["structuredContent"]["recipe"],"changes":[
                {"action":"add_step","step":{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{}}}
            ]}}}), &catalog()).unwrap();
        assert_eq!(
            invalid["result"]["structuredContent"]["code"],
            "recipe_edit_rejected"
        );
        assert_eq!(invalid["result"]["isError"], true);
    }

    #[test]
    fn mcp_rejects_unknown_methods_and_oversized_lines() {
        let unavailable = mcp_site_architect_message(
            json!({"jsonrpc":"2.0","id":8,"method":"execution/start"}),
            &catalog(),
        )
        .unwrap();
        assert_eq!(unavailable["error"]["code"], -32601);

        // A caller's claimed grant, role or tenant is never a valid way to
        // promote this read-only MCP authoring process into a Start issuer.
        for name in [
            "site_architect_run",
            "site_architect_request_grant",
            "site_architect_start_one_step",
        ] {
            let refused = tool_call(
                name,
                json!({
                    "request_id":"1285d5a3-afee-40aa-b334-7a47a43d6dd7",
                    "tenant_id":"SENTINEL-FOREIGN-TENANT",
                    "operator_socket":"/private/SENTINEL-OPERATOR-SOCKET",
                    "role":"admin"
                }),
            );
            assert_eq!(refused["result"]["isError"], true);
            assert_eq!(
                refused["result"]["structuredContent"]["code"],
                "tool_unavailable"
            );
            assert!(!refused.to_string().contains("SENTINEL"));
        }
        let oversized = vec![b'a'; SITE_ARCHITECT_MCP_MAX_MESSAGE_BYTES + 1];
        assert!(mcp_bounded_line(&mut std::io::Cursor::new(oversized)).is_err());
    }
}
