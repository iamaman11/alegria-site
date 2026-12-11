#[cfg(unix)]
pub mod astro_build_adapter;
pub mod dataforseo_serp_adapter;
#[cfg(windows)]
pub mod docker_named_pipe;
pub mod editorial_llm_adapter;
pub mod expert_extraction_core;
pub mod hyper_adapter;
pub mod manual_llm_queue;
#[cfg(unix)]
mod media_asset_adapter;
pub mod playwright_rs_adapter;
pub mod proto_runtime_payload_store;
#[cfg(unix)]
pub mod publishing_owner_adapter;
pub mod raw_crawl_adapter;
pub mod reqwest_adapter;
pub mod runtime_storage;
pub use postgres_store::sqlx_adapter;
pub mod sqlx_context_bundle_adapter;
pub mod sqlx_dead_letter_adapter;
pub mod sqlx_execution_runs_adapter;
pub mod sqlx_freshness_adapter;
pub mod sqlx_hitl_runtime_adapter;
pub mod sqlx_outbox_adapter;
pub mod sqlx_page_html_adapter;
pub mod sqlx_pipeline_runtime_adapter;
pub use postgres_store::sqlx_reconcile_adapter;
pub use postgres_store::sqlx_reconcile_runtime_adapter;
pub use postgres_store::sqlx_runtime_health_adapter;
pub mod sqlx_runtime_outbox_adapter;
pub mod sqlx_seo_adapter;
pub mod sqlx_seo_cms_adapter;
pub mod sqlx_serp_adapter;
pub mod sqlx_source_projection_adapter;
pub mod sqlx_static_site_adapter;
pub mod sqlx_step_ledger_adapter;
pub mod sqlx_truth_write_adapter;
pub mod sqlx_verified_rule_instances_adapter;
pub mod static_site_builder_adapter;
pub mod tokio_postgres_adapter;
pub mod tower_adapter;
pub mod tracing_adapter;
pub mod truth_extraction_llm_adapter;
pub mod verified_rule_projection_adapter;
pub mod vertex_gemini_runtime;
pub mod voyage_api_adapter;
