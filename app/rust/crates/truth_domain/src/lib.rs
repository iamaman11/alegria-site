//! Typed, deterministic Truth candidate and verification decisions.
//! External effects and durable workflow orchestration belong to adapters/runtime.

pub mod authored_source;
pub mod candidate_intake;
pub mod completeness;
pub mod contradictions;
pub mod evidence;
pub mod fact_verifier;
pub mod hitl_decision;
pub mod knowledge_candidate_store;
pub mod knowledge_entities;
pub mod knowledge_model;
pub mod knowledge_operations;
pub mod knowledge_schema_store;
pub mod observation_contract;
pub mod operation_owner_schema_json;
pub mod operations;
pub mod persisted_candidates;
pub mod procedural_candidates;
pub mod research_questions;
pub mod review_decisions;
pub mod review_effect_contract;
pub mod review_write_contract;
pub mod semantic_truth_write;
pub mod site_scope;
pub mod source_catalog;
pub mod source_derivation;
pub mod source_fragment_decisions;
pub mod source_observation_contract;
pub mod source_policy;
pub mod support_applicability;
pub mod truth_candidates;
pub mod truth_governance;
pub mod vector_candidates_contract;
pub mod verified_commit_contract;
pub mod verified_knowledge_read;
pub mod verified_support_contract;
