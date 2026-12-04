//! Shared canonical PostgreSQL support selection and applicability projection.
//! The native entry has no direct table grants, no network and no writes.
use std::collections::{BTreeMap, BTreeSet};

use primitives::errors::DomainError;
use sqlx::{postgres::PgRow, PgPool, Row};
use truth_domain::{
    support_applicability as applicability,
    verified_support_contract::{
        KnowledgeFailureV1, SupportResolutionReasonV1, VerifiedSupportDiagnosticV1,
        VerifiedSupportFactV1, VerifiedSupportResultV1, VerifiedSupportScopeV1,
    },
};
use uuid::Uuid;

use crate::sqlx_error::classify_sqlx;

// The verified source quotation is the only factual prose that can be
// published without a separate semantic editorial validation. Do not
// manufacture amounts, currencies or durations from optional params.
fn verified_support_fragment(evidence_quote: &str) -> String {
    evidence_quote.trim().to_string()
}

#[cfg(test)]
mod verified_fragment_tests {
    use super::verified_support_fragment;

    #[test]
    fn preserves_source_quote_without_inferred_fee_or_timing_values() {
        let quote = "The processing period depends on the responsible authority.";
        assert_eq!(verified_support_fragment(quote), quote);
        assert!(!verified_support_fragment(quote).contains("days"));
    }

    #[test]
    fn does_not_add_currency_or_document_requirements() {
        let quote = "An additional service charge may apply.";
        let fragment = verified_support_fragment(quote);
        assert_eq!(fragment, quote);
        assert!(!fragment.contains("EUR"));
        assert!(!fragment.contains("Required document"));
    }
}

pub async fn resolve_verified_fact_support<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    context_key: &str,
    applicant_profile: &str,
) -> Result<applicability::ResolvedVerifiedSupportBundle<VerifiedSupportFactV1>, DomainError> {
    let rows = sqlx::query(
        "SELECT * FROM verified.support_candidate_rows_v1($1,$2,NULL,NULL)
         ORDER BY role_type,rule_instance_id",
    )
    .bind(context_key.to_owned())
    .bind(applicant_profile.to_owned())
    .fetch_all(executor)
    .await
    .map_err(classify_sqlx)?;
    resolve_rows(rows, applicant_profile)
}

fn resolve_rows(
    rows: Vec<PgRow>,
    applicant_profile: &str,
) -> Result<applicability::ResolvedVerifiedSupportBundle<VerifiedSupportFactV1>, DomainError> {
    let mut candidates = Vec::new();
    let mut semantic_key_by_id = BTreeMap::<String, (String, String)>::new();
    for row in rows {
        let rule_instance_id: String = row.try_get("rule_instance_id").map_err(classify_sqlx)?;
        let has_profile_overrides: bool = row
            .try_get("has_profile_overrides")
            .map_err(classify_sqlx)?;
        let has_apply_profile: bool = row.try_get("has_apply_profile").map_err(classify_sqlx)?;
        let has_conditional_profile: bool = row
            .try_get("has_conditional_profile")
            .map_err(classify_sqlx)?;
        let has_exclude_profile: bool =
            row.try_get("has_exclude_profile").map_err(classify_sqlx)?;
        let has_waive_exception: bool =
            row.try_get("has_waive_exception").map_err(classify_sqlx)?;
        let has_remove_exception: bool =
            row.try_get("has_remove_exception").map_err(classify_sqlx)?;
        let has_replace_exception: bool = row
            .try_get("has_replace_exception")
            .map_err(classify_sqlx)?;
        let has_add_requirement_exception: bool = row
            .try_get("has_add_requirement_exception")
            .map_err(classify_sqlx)?;
        let has_unresolved_exception_conditions: bool = row
            .try_get("has_unresolved_exception_conditions")
            .map_err(classify_sqlx)?;
        let role_type: String = row.try_get("role_type").map_err(classify_sqlx)?;
        let concept_key: String = row.try_get("concept_key").map_err(classify_sqlx)?;
        semantic_key_by_id.insert(rule_instance_id.clone(), (role_type.clone(), concept_key));
        let source_type: String = row.try_get("source_type").map_err(classify_sqlx)?;
        let trust_level: i32 = row.try_get("trust_level").map_err(classify_sqlx)?;
        let source_tier = match (source_type.as_str(), trust_level) {
            ("government", _) | (_, 5) => "official",
            ("vfs", _) | (_, 4) => "regulated_partner",
            ("internal", _) => "internal_verified",
            ("niche_agency", _) => "industry_reference",
            _ => "editorial_reference",
        };
        let effective_to = row
            .try_get::<Option<String>, _>("effective_to")
            .map_err(classify_sqlx)?
            .unwrap_or_default();
        let freshness_class: String = row.try_get("freshness_class").map_err(classify_sqlx)?;
        let support = VerifiedSupportFactV1 {
            fragment_text: verified_support_fragment(
                &row.try_get::<String, _>("evidence_quote")
                    .map_err(classify_sqlx)?,
            ),
            support_ref: rule_instance_id.clone(),
            role_type,
            source_label: row.try_get("source_label").map_err(classify_sqlx)?,
            source_url: row.try_get("source_url").map_err(classify_sqlx)?,
            source_tier: source_tier.to_string(),
            freshness_class,
            observed_at: row
                .try_get::<Option<String>, _>("effective_from")
                .map_err(classify_sqlx)?
                .unwrap_or_default(),
            valid_until: effective_to,
        };
        candidates.push((
            applicability::ApplicabilityRuleCandidate {
                rule_instance_id,
                has_profile_overrides,
                has_apply_profile,
                has_conditional_profile,
                has_exclude_profile,
                has_waive_exception,
                has_remove_exception,
                has_replace_exception,
                has_add_requirement_exception,
                has_unresolved_exception_conditions,
            },
            support,
        ));
    }
    let mut resolution = applicability::resolve_support_candidates(applicant_profile, candidates);
    // The public page has one value per semantic rule. A global and a
    // profile-scoped rule for the same concept cannot both be silently
    // presented as independent universal facts.
    let mut ids_by_semantic = BTreeMap::<(String, String), Vec<String>>::new();
    for support in &resolution.included {
        if let Some(key) = semantic_key_by_id.get(&support.support_ref) {
            ids_by_semantic
                .entry(key.clone())
                .or_default()
                .push(support.support_ref.clone());
        }
    }
    let overlaps = ids_by_semantic
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .flat_map(|(_, ids)| ids)
        .collect::<BTreeSet<_>>();
    if !overlaps.is_empty() {
        resolution
            .included
            .retain(|support| !overlaps.contains(&support.support_ref));
        for rule_instance_id in overlaps {
            resolution
                .unresolved_rules
                .push(applicability::overlapping_truth_diagnostic(
                    rule_instance_id,
                    applicant_profile,
                ));
        }
    }
    Ok(resolution)
}

/// Exact native History seal. The owner constructs this only after checking
/// the actual reciprocal parent/Child; SQL independently checks governance.
pub struct VerifiedSupportRun<'a> {
    pub run_id: Uuid,
    pub instance: &'a str,
    pub parent_run: &'a str,
    pub plan_hash: &'a str,
    pub parent_start: &'a [u8],
    pub input_bytes: &'a [u8],
}

pub async fn read_verified_support_for_run(
    pool: &PgPool,
    request: &VerifiedSupportScopeV1,
    run: VerifiedSupportRun<'_>,
) -> Result<VerifiedSupportResultV1, KnowledgeFailureV1> {
    use KnowledgeFailureV1 as F;
    let scope = request.validate()?;
    let mut tx = pool.begin().await.map_err(read_error)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(read_error)?;
    let rows = sqlx::query(
        "SELECT * FROM pipeline.read_verified_support_for_run_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
         ORDER BY role_type,rule_instance_id",
    )
    .bind(run.run_id)
    .bind(run.instance)
    .bind(&request.tenant_id)
    .bind(&request.context_key)
    .bind(&scope.applicant_profile)
    .bind(&scope.country_code)
    .bind(&scope.visa_type)
    .bind(run.parent_run)
    .bind(run.plan_hash)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .fetch_all(&mut *tx)
    .await
    .map_err(read_error)?;
    let as_of_date: String = sqlx::query_scalar("SELECT CURRENT_DATE::text")
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
    let resolution = resolve_rows(rows, &scope.applicant_profile).map_err(|_| F::InvalidSupport)?;
    let diagnostics = |entries: Vec<applicability::SupportResolutionDiagnostic>| {
        entries
            .into_iter()
            .map(|entry| {
                Ok(VerifiedSupportDiagnosticV1 {
                    rule_instance_id: entry.rule_instance_id,
                    reason: SupportResolutionReasonV1::from_code(&entry.reason_code)?,
                })
            })
            .collect::<Result<Vec<_>, KnowledgeFailureV1>>()
    };
    let result = VerifiedSupportResultV1 {
        scope: request.clone(),
        scope_signature: scope.scope_signature,
        as_of_date,
        facts: resolution.included,
        excluded_rules: diagnostics(resolution.excluded_rules)?,
        unresolved_rules: diagnostics(resolution.unresolved_rules)?,
        applied_overrides: diagnostics(resolution.applied_overrides)?,
    };
    result.validate_for(request)?;
    tx.commit().await.map_err(read_error)?;
    Ok(result)
}

fn read_error(error: sqlx::Error) -> KnowledgeFailureV1 {
    if error.as_database_error().is_some_and(|db| {
        db.code()
            .is_some_and(|code| code == "AV001" || code == "42501")
    }) {
        KnowledgeFailureV1::ReadDenied
    } else {
        KnowledgeFailureV1::DatabaseUnavailable
    }
}
