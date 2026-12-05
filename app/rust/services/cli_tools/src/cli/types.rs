use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use contracts::generated::alegria::temporal::v1::{
    CrawlSourcesOutputPayload, FactExtractionInputPayload, ProjectionBarrierAuditOutputPayload,
    RawKnowledgeIngestionInputPayload, RawKnowledgeIngestionOutputPayload, ValidationInputPayload,
};
use temporal_gateway::TemporalSeoWorkflowControlAdapter;
use postgres_store::sqlx_hitl_adapter;
use infrastructure::adapters::sqlx_reconcile_adapter::{
    reconcile_target_system_default, ReconcileOptionsRecord,
};
use infrastructure::adapters::{
    raw_crawl_adapter,
    reqwest_adapter::new_default_client,
    sqlx_adapter::connect_pg,
};
use crate::analytics_client::AnalyticsClient;
use crate::fact_verifier_json::{verify_fact_json, verify_numeric_rule_json};
use prost::Message;
use seo_application::cms_review::{apply_human_review_decision, ApplyHumanReviewDecisionInput};
use seo_ports::{CmsReviewDecisionOutcome, CmsReviewDecisionPort, CmsReviewDecisionRequest};
use serde_json::{json, Value};
use sqlx::{types::Json, Row};
use std::collections::HashMap;
use std::error::Error;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use uuid::Uuid;

/// A narrow, explicit cutover boundary: old direct site commands are not
/// silently reinterpreted as Temporal workflows. They remain discoverable in
/// CLI help, but fail before any DB/network I/O until a canonical operation
/// plan runner replaces their fixed four-stage implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnsupportedDirectSiteCommand {
    SeoRun,
    CrawlPendingSources,
}

impl fmt::Display for UnsupportedDirectSiteCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let command = match self {
            Self::SeoRun => "seo-run",
            Self::CrawlPendingSources => "crawl-pending-sources",
        };
        write!(
            f,
            "CLI_DIRECT_SITE_COMMAND_DISABLED: {command} cannot execute during operation-plan cutover; use the canonical Temporal workflow operator, not direct SQL/provider execution"
        )
    }
}

impl Error for UnsupportedDirectSiteCommand {}

#[derive(Parser, Debug)]
#[command(name = "cli_tools")]
#[command(about = "Alegria Rust CLI tools", long_about = None)]
#[command(version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// A native, offline authoring surface. This subcommand never starts a
/// workflow, opens a provider connection or grants owner admission.
#[derive(Subcommand, Debug)]
enum SiteArchitectCommand {
    /// Print the installed siteArchitect product version without loading owners.
    Version,
    /// Show the trusted, installed operation catalog and declared contracts.
    Tools,
    /// Audit the V3 owner DTO coverage of a candidate catalog offline.
    CatalogAudit {
        /// Candidate catalog JSON file, or '-' for bounded stdin.
        #[arg(long)]
        catalog_file: String,
        /// Require this operation@revision. May be repeated.
        #[arg(long = "require")]
        required_operations: Vec<String>,
    },
    /// Assemble the complete product catalog from exact native V3 exports offline.
    CatalogAssemble {
        /// Full GitHub source SHA shared by every native owner export.
        #[arg(long)]
        source_sha: String,
        /// Native owner export JSON file; repeat for each export.
        #[arg(long = "export-file", required = true)]
        export_files: Vec<String>,
    },
    /// Inspect one installed operation and optionally check its typed settings.
    Operation {
        /// Exact installed operation identifier, not a provider URL or route.
        #[arg(long)]
        id: String,
        /// Version of the exact installed operation contract.
        #[arg(long)]
        revision: u32,
        /// Optional provider settings JSON object, or '-' for bounded stdin.
        #[arg(long)]
        parameters_file: Option<String>,
    },
    /// Check a recipe containing exactly one operation, without running it.
    OneStep {
        /// Single-step recipe JSON, or '-' for one bounded stdin payload.
        #[arg(long)]
        recipe_file: String,
    },
    /// Validate a versioned recipe without running or authenticating sources.
    Check {
        /// Recipe JSON path, or '-' for one bounded stdin JSON payload.
        #[arg(long)]
        recipe_file: String,
    },
    /// Compare two plans structurally; does not measure SEO outcomes.
    Diff {
        /// First recipe JSON path (or '-' for stdin).
        #[arg(long)]
        first_file: String,
        /// Second recipe JSON path (or '-' for stdin; only one stdin permitted).
        #[arg(long)]
        second_file: String,
    },
    /// Inspect an already completed V2 DAG receipt, without live attestation.
    Inspect {
        /// Saved plan JSON path, or '-' for one bounded stdin payload.
        #[arg(long)]
        plan_file: String,
        /// Saved receipt JSON path (or '-' if plan is a file).
        #[arg(long)]
        receipt_file: String,
    },
    /// Compare stored outputs only if both runs share exact external bytes.
    CompareResults {
        #[arg(long)]
        first_plan_file: String,
        #[arg(long)]
        first_receipt_file: String,
        #[arg(long)]
        second_plan_file: String,
        #[arg(long)]
        second_receipt_file: String,
    },
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Serve siteArchitect authoring tools over local MCP stdio.
    #[command(name = "mcp-site-architect")]
    McpSiteArchitect,
    /// Compose and inspect site hypotheses without rebuilding the application.
    #[command(name = "site-architect")]
    SiteArchitect {
        #[command(subcommand)]
        action: SiteArchitectCommand,
    },
    /// Retrieve the next pending typed LLM request for manual execution.
    LlmNext {
        #[arg(long)]
        database_url: Option<String>,
    },
    /// Validate and persist a ChatGPT response, then wake the Temporal run.
    LlmSubmit {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        response_file: String,
        #[arg(long)]
        model_key: String,
        #[arg(long)]
        temporal_url: Option<String>,
        #[arg(long, default_value = "default")]
        temporal_namespace: String,
    },
    CheckRustMigrationContract {
        #[arg(long, default_value = ".")]
        root: String,
        #[arg(
            long,
            default_value = "automation/reports/rust_migration_contract.rust.json"
        )]
        report_json: String,
        #[arg(long, default_value_t = false)]
        strict: bool,
    },
    CheckFactVerifierParity {
        #[arg(long, default_value = ".")]
        root: String,
        #[arg(
            long,
            default_value = "automation/reports/fact_verifier_parity.rust.json"
        )]
        report_json: String,
    },
    ComputeContentHash {
        #[arg(long)]
        text: String,
    },
    ComputeBytesHash {
        #[arg(long)]
        hex: String,
    },
    ComputeStableRuleId {
        #[arg(long, num_args = 1..)]
        parts: Vec<String>,
    },
    EncodeFactInput {
        #[arg(long)]
        sections_json: String,
    },
    EncodeValidationInput {
        #[arg(long)]
        required_links_json: String,
        #[arg(long)]
        required_keys_json: String,
        #[arg(long)]
        used_rule_keys_json: String,
        #[arg(long)]
        used_fact_keys_json: String,
        #[arg(long)]
        url_norm: String,
    },
    ReconcileTargetSystem {
        #[arg(long)]
        target_system: String,
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        #[arg(long, default_value_t = 10)]
        max_retry_count: i32,
        #[arg(long, default_value_t = 500)]
        batch_limit: i64,
        #[arg(long, default_value_t = 0)]
        requeue_base_delay_sec: i64,
        #[arg(long, default_value_t = 15)]
        requeue_jitter_sec: i64,
    },
    BuildStaticSite {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long, default_value = "app/rust/dist/static-site")]
        output_dir: String,
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
    },
    /// Recover missing semantic sections from existing HTML bytes; no network or LLM.
    RawReextractEmpty {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_id: i64,
    },
    /// Reconcile historical needs_hitl candidates into the same review queue.
    TruthHitlReconcile {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        context_key: String,
    },
    /// List candidate reviews and exact source evidence without approval.
    TruthHitlList {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        context_key: String,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    TruthHitlShow {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        task_key: String,
    },
    /// Record human review only; independent truth recheck remains mandatory.
    TruthHitlDecide {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        task_key: String,
        #[arg(long)]
        actor_role: String,
        #[arg(long)]
        decision: String,
        #[arg(long)]
        reason: String,
    },
    /// Disabled during #94 cutover: use the existing Temporal source-acquisition workflow.
    /// This command fails before any provider or database I/O.
    CrawlPendingSources {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long, default_value = "")]
        run_id: String,
        #[arg(long, default_value = "")]
        query_batch_key: String,
        #[arg(long, default_value_t = 25)]
        limit: i64,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        emit_qdrant: bool,
    },
    CmsReviewList {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    CmsReviewShow {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
        /// Inspect an immutable pending revision, even when an older one is live.
        #[arg(long)]
        revision_id: Option<String>,
    },
    CmsPublishStatus {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
    },
    CmsTraceabilityInspect {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
    },
    CmsBlockersInspect {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
    },
    SeoRebuildBacklogInspect {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        page_node_key: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    SeoSupportBundleInspect {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        context_key: String,
    },
    SeoPostPublishFeedbackProbe {
        #[arg(long, default_value = "http://127.0.0.1:50051")]
        analytics_addr: String,
        #[arg(long, default_value_t = false)]
        require_gsc: bool,
        #[arg(long)]
        report_json: Option<String>,
    },
    SeoReleaseRestoreGate {
        #[arg(long, default_value = ".")]
        root: String,
        #[arg(long, default_value_t = false)]
        run_ci_verify: bool,
        #[arg(long, default_value_t = false)]
        run_temporal_gate: bool,
        #[arg(long, default_value_t = false)]
        run_restore_drill: bool,
        #[arg(long)]
        report_json: Option<String>,
    },
    SeoCutoverShadowVerify {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        legacy_run_id: String,
        #[arg(long)]
        cutover_run_id: String,
        #[arg(long, default_value_t = false)]
        strict: bool,
        #[arg(long)]
        report_json: Option<String>,
    },
    CmsApprovePublish {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        temporal_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
        /// Exact immutable revision being reviewed; required for every decision.
        #[arg(long)]
        revision_id: String,
        #[arg(long)]
        actor_role: String,
        #[arg(long, default_value = "")]
        reason: String,
        #[arg(long, default_value = "app/rust/dist/static-site")]
        output_dir: String,
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
    },
    CmsBlock {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        temporal_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
        #[arg(long)]
        revision_id: String,
        #[arg(long)]
        actor_role: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
    CmsReopen {
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        temporal_url: Option<String>,
        #[arg(long)]
        page_node_key: String,
        #[arg(long)]
        revision_id: String,
        #[arg(long)]
        actor_role: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Disabled during #94 cutover: use temporal_starter for registered workflows.
    /// No old fixed-phase execution is silently translated into a new plan.
    SeoRun {
        #[command(subcommand)]
        scenario: SeoRunCommand,
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long)]
        context_key: Option<String>,
        #[arg(long, default_value = "alegria-site")]
        market: String,
        #[arg(long, default_value = "ru-RU")]
        locale: String,
        #[arg(long, default_value = "ES")]
        country_code: String,
        #[arg(long, default_value = "tourist")]
        visa_type: String,
        #[arg(long)]
        visa_subtype: Option<String>,
        #[arg(long, default_value = "standard")]
        applicant_profile: String,
        #[arg(long, default_value = "RU")]
        citizenship_code: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        bootstrap_context: bool,
        #[arg(long = "query")]
        queries: Vec<String>,
        #[arg(long)]
        query_batch_key: Option<String>,
        #[arg(long, default_value = "app/rust/dist/static-site")]
        output_dir: String,
        #[arg(long, default_value = "https://example.com")]
        base_url: String,
        #[arg(long, default_value_t = false)]
        publish: bool,
        #[arg(long, default_value_t = false)]
        require_preapproved_decision: bool,
        #[arg(long, default_value_t = false)]
        warn_only_projections: bool,
    },
}

#[derive(Subcommand, Debug, Clone, Copy)]
enum SeoRunCommand {
    Planning,
    Drafting,
    Publish,
    Full,
    Rebuild,
    CrawlIngest,
}

#[derive(Debug)]
struct Finding {
    level: &'static str,
    code: &'static str,
    message: String,
}

#[derive(Debug)]
struct StepPayloadBlob {
    payload_type: String,
    payload_bytes: Vec<u8>,
}

const CUTOVER_PHASE_M1_LEDGER_STEPS: &[&str] = &[
    "seo_preflight",
    "serp_ingest",
    "crawl_sources",
    "whole_page_semantic_pass",
    "page_utility_classifier",
    "dom_block_relevance_filter",
    "sectioning",
    "sectioning_contract_gate",
    "cas_gate",
    "raw_evidence_register",
    "projection_barrier(raw_evidence)",
    "layer_router",
    "subspan_layer_router",
    "entity_span_detection",
    "canonical_mapping",
    "ontology_intake_gate",
    "procedural_extraction",
    "operational_extraction",
    "editorial_extraction",
    "seo_signal_extraction",
    "commercial_signal_extraction",
    "extraction_schema_validate",
    "candidate_validation",
    "triple_builder",
    "completeness_judge",
    "resolution_loop",
    "contradiction_gate",
    "truth_adjudication",
    "verified_truth_write",
    "graph_admissibility_gate",
    "retrieval_admissibility_gate",
    "neo4j_sync",
    "voyage_qdrant_sync",
    "projection_barrier(semantic_projection)",
];

const CUTOVER_PHASE_M1_NON_LEDGERED_ACTIVITY_STEPS: &[&str] = &[
    "load_verified_support_bundle.initial",
    "load_verified_support_bundle.refresh",
];

const CUTOVER_PHASE_M2_LEDGER_STEPS: &[&str] = &[
    "serp_normalize",
    "opportunity_build",
    "ia_build",
    "link_recommend",
    "global_site_reconcile",
    "projection_barrier(global_site_reconcile)",
    "truth_admissibility_gate",
    "draft_assemble",
    "editorial_draft_generate",
    "draft_normalize",
    "content_contract_validate",
    "draft_qa",
    "cms_request_review",
    "human_approval_wait",
    "load_cms_approval_decision",
    "cms_publish_approved",
    "publish_materialize",
    "render_preview_validate",
    "finalize_publish",
    "projection_barrier(publish)",
    "rebuild_detect",
];

const LEGACY_PHASE_M2_LEDGER_STEPS: &[&str] = &[
    "serp_normalize",
    "opportunity_build",
    "ia_build",
    "link_recommend",
    "global_site_reconcile",
    "draft_assemble",
    "editorial_draft_generate",
    "draft_normalize",
    "content_contract_validate",
    "draft_qa",
    "cms_publish",
    "load_cms_approval_decision",
    "publish_materialize",
    "render_preview_validate",
    "finalize_publish",
    "rebuild_detect",
];

