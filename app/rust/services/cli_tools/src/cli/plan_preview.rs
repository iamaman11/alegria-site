// Both CLI and stdio enter the owner's strict two-port codec. Only the CLI
// accepts filenames. MCP arguments cannot select files or an execution route.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanPreviewReport<'a> {
    status: &'static str,
    schema_revision: u16,
    snapshot_verified: bool,
    write_started: bool,
    changes: seo_steps::site_plan_author::preview::SitePlanPreview<'a>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanPreviewDiagnostic {
    code: String,
    item_index: Option<u32>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanPreviewFailure {
    status: &'static str,
    code: &'static str,
    write_started: bool,
    diagnostic: Option<PlanPreviewDiagnostic>,
    next_action: &'static str,
}

fn site_architect_preview_data(current: Vec<u8>, edits: Vec<u8>) -> std::result::Result<Value, Value> {
    use seo_steps::operation_owner_schema_json::{preview_site_plan_changes, SeoStepsPureWireError};
    use seo_steps::site_plan_author::preview::preview;

    let changes = preview_site_plan_changes(current, edits).map_err(|error| {
        let code = match error {
            SeoStepsPureWireError::InputTooLarge => "plan_input_too_large",
            SeoStepsPureWireError::OutputTooLarge => "plan_output_too_large",
            SeoStepsPureWireError::DiagnosedFailure { .. } => "plan_edit_rejected",
            _ => "invalid_plan_input",
        };
        let diagnostic = error.diagnostic();
        let next_action = match diagnostic.as_ref().map(|d| d.code.as_str()) {
            Some("planning.invalid_scope") => "check_current_scope",
            Some("planning.invalid_snapshot") => "reload_current_snapshot",
            Some("planning.published_identity_changed") => "preserve_published_page_identity",
            _ => "review_snapshot_and_edits",
        };
        json!(PlanPreviewFailure {
            status: "invalid",
            code,
            write_started: false,
            diagnostic: diagnostic.map(|d| PlanPreviewDiagnostic {
                code: d.code,
                item_index: d.item_index,
            }),
            next_action,
        })
    })?;
    Ok(json!(PlanPreviewReport {
        status: "offline_preview_only",
        schema_revision: 1,
        snapshot_verified: false,
        write_started: false,
        changes: preview(&changes),
    }))
}

const PLAN_PREVIEW_TOOL: &str = "site_architect_plan_preview";
const PLAN_PREVIEW_CURSOR: &str = "site-architect-plan-v1";

#[derive(serde::Serialize, schemars::JsonSchema)]
#[allow(dead_code)]
#[serde(untagged)]
enum McpPlanPreviewOutput {
    Preview(PlanPreviewReport<'static>),
    Rejected(PlanPreviewFailure),
    Problem(McpSafeProblem),
}

fn mcp_plan_preview_page() -> Value {
    // Both previews share a page, so their complete schemas fit without reducing
    // the field coverage or changing the size budget of the existing catalog.
    let mut output = json!(schemars::schema_for!(McpPlanPreviewOutput));
    output["type"] = json!("object");
    json!({"tools": [{
        "name": PLAN_PREVIEW_TOOL,
        "title": "Preview site plan edits",
        "description": format!("Compare local current (planning.site_plan.read@1 output) and edits. Returns page and link changes without saving, publishing or checking snapshot freshness. On failure inspect the zero-based diagnostic.item_index. For visa scopes, allowed applicant_profile values are {}.", truth_domain::site_scope::ALLOWED_APPLICANT_PROFILES.join(", ")),
        "inputSchema": mcp_input_dto_schema::<seo_steps::site_plan_author::AuthorSitePlanInputV1>(),
        "outputSchema": output,
        "annotations": {"readOnlyHint":true, "openWorldHint":false}
    }, source_preview::descriptor()]})
}

fn mcp_plan_preview(args: Value) -> (Value, bool) {
    use seo_steps::site_plan_author::AuthorSitePlanInputV1;

    let input = match serde_json::from_value::<AuthorSitePlanInputV1>(args) {
        Ok(input) => input,
        Err(error) => return (mcp_bad_arguments(error), true),
    };
    let (Ok(current), Ok(edits)) = (
        serde_json::to_vec(&input.current),
        serde_json::to_vec(&input.edits),
    ) else {
        return (mcp_bad_arguments("invalid plan"), true);
    };
    match site_architect_preview_data(current, edits) {
        Ok(report) if !mcp_site_architect_authoring_envelope_too_large(&report) => (report, false),
        Ok(_) => (site_architect_problem(
            "plan_preview_too_large",
            "The change list exceeds the preview response budget.",
            "Preview fewer changes together.",
        ), true),
        Err(problem) => (problem, true),
    }
}
