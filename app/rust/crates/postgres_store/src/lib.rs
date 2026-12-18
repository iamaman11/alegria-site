//! PostgreSQL-owned persistence for Outbox leasing and reconciliation.
//!
//! The owner has no Qdrant, Neo4j, Temporal SDK, HTTP or browser dependency.
//! Reconciliation mutates *PostgreSQL outbox state*, not the target projections.
//! Other SQLx adapters can migrate into this owner as their dependencies allow.

pub mod cms_evidence;
pub mod cms_publication;
pub mod knowledge_graph;
pub mod knowledge_schema_store;
pub mod knowledge_windows;
pub mod monitoring_observations;
pub mod planning_navigation;
pub mod planning_projection;
pub mod planning_write;
pub mod produced_input;
pub mod raw_snapshot_write;
pub mod runtime_outbox_write;
pub mod scoped_observation;
pub mod site_architecture;
pub mod site_plan_commit;
pub mod site_plan_upload;
pub mod site_project;
pub mod sqlx_adapter;
pub mod sqlx_error;
pub mod sqlx_outbox_adapter;
pub mod sqlx_projection_rows;
pub mod sqlx_reconcile_adapter;
pub mod sqlx_reconcile_runtime_adapter;
pub mod sqlx_runtime_health_adapter;

pub use runtime_models::{ReconcileSummary, ReconcileTargetReportRecord};
pub mod sqlx_hitl_adapter;
pub mod truth_review_effect_v3;
pub mod truth_source_fence;
pub mod truth_source_observation;
pub mod truth_source_registry;
pub mod vector_projection_owner_v1;
pub mod verified_support;
pub mod verified_truth_commit;
pub mod verified_truth_projection;
pub mod verified_truth_state;
pub mod verified_truth_write;
