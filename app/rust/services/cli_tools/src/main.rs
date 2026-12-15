#[path = "cli/fact_verifier_json.rs"]
mod fact_verifier_json;

#[path = "cli/analytics_client.rs"]
mod analytics_client;

#[path = "cli/site_architect_docker/mod.rs"]
mod site_architect_docker;

include!("cli/types.rs");
include!("cli/site_architect.rs");
include!("cli/plan_preview.rs");
#[path = "cli/source_preview.rs"]
mod source_preview;
include!("cli/mcp_site_architect.rs");
include!("cli/report_helpers.rs");
include!("cli/contract_gates.rs");
include!("cli/static_site.rs");
include!("cli/truth_hitl.rs");
include!("cli/cms_inspect.rs");
include!("cli/release_cutover.rs");
include!("cli/cms_decision.rs");
include!("cli/manual_llm.rs");
include!("cli/main_entry.rs");
