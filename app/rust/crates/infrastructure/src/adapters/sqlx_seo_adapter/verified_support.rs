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

async fn resolve_verified_fact_support<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    context_key: &str,
    applicant_profile: &str,
    tenant_id: Option<&str>,
    current_sources: Option<Vec<String>>,
) -> Result<applicability::ResolvedVerifiedSupportBundle<SeoVerifiedFactSupportState>, DomainError>
{
    let rows = sqlx::query(
        r#"
        SELECT
            r.rule_instance_id,
            r.concept_key,
            r.role_type,
            r.params,
            r.evidence_quote,
            r.effective_from::text AS effective_from,
            r.effective_to::text AS effective_to,
            COALESCE(r.freshness_class, 'unknown') AS freshness_class,
            COALESCE(c.label_ru, c.concept_key, r.concept_key) AS concept_label,
            COALESCE(s.source_label, '') AS source_label,
            COALESCE(NULLIF(evidence_page.final_url, ''), evidence_page.url) AS source_url,
            COALESCE(s.source_type, 'editorial') AS source_type,
            COALESCE(s.trust_level, 3) AS trust_level,
            EXISTS (
                SELECT 1
                FROM verified.rule_instance_profiles rp_any
                WHERE rp_any.rule_instance_id = r.rule_instance_id
            ) AS has_profile_overrides,
            EXISTS (
                SELECT 1
                FROM verified.rule_instance_profiles rp_apply
                WHERE rp_apply.rule_instance_id = r.rule_instance_id
                  AND rp_apply.profile_key = $2
                  AND rp_apply.applicability = 'applies'
                  AND rp_apply.condition_json IS NULL
            ) AS has_apply_profile,
            EXISTS (
                SELECT 1
                FROM verified.rule_instance_profiles rp_conditional
                WHERE rp_conditional.rule_instance_id = r.rule_instance_id
                  AND rp_conditional.profile_key = $2
                  AND (
                    rp_conditional.applicability = 'conditional'
                    OR rp_conditional.condition_json IS NOT NULL
                  )
            ) AS has_conditional_profile,
            EXISTS (
                SELECT 1
                FROM verified.rule_instance_profiles rp_exclude
                WHERE rp_exclude.rule_instance_id = r.rule_instance_id
                  AND rp_exclude.profile_key = $2
                  AND rp_exclude.applicability = 'excludes'
            ) AS has_exclude_profile,
            EXISTS (
                SELECT 1
                FROM verified.rule_exceptions re
                WHERE re.rule_instance_id = r.rule_instance_id
                  AND re.status = 'verified'
                  AND re.profile_key = $2
                  AND re.override_kind = 'waive'
            ) AS has_waive_exception,
            EXISTS (
                SELECT 1
                FROM verified.rule_exceptions re
                WHERE re.rule_instance_id = r.rule_instance_id
                  AND re.status = 'verified'
                  AND re.profile_key = $2
                  AND re.override_kind = 'remove_requirement'
            ) AS has_remove_exception,
            EXISTS (
                SELECT 1
                FROM verified.rule_exceptions re
                WHERE re.rule_instance_id = r.rule_instance_id
                  AND re.status = 'verified'
                  AND re.profile_key = $2
                  AND re.override_kind = 'replace_value'
            ) AS has_replace_exception,
            EXISTS (
                SELECT 1
                FROM verified.rule_exceptions re
                WHERE re.rule_instance_id = r.rule_instance_id
                  AND re.status = 'verified'
                  AND re.profile_key = $2
                  AND re.override_kind = 'add_requirement'
            ) AS has_add_requirement_exception,
            EXISTS (
                SELECT 1
                FROM verified.rule_exceptions re_conditions
                WHERE re_conditions.rule_instance_id = r.rule_instance_id
                  AND re_conditions.status = 'verified'
                  AND (
                    re_conditions.profile_key = $2
                    OR re_conditions.profile_key IS NULL
                  )
            ) AS has_unresolved_exception_conditions
        FROM verified.rule_instances r
        LEFT JOIN kb.concepts c ON c.concept_key = r.concept_key
        LEFT JOIN kb.sources s ON s.source_key = r.source_key
        JOIN raw.sections evidence_section ON evidence_section.id = r.evidence_section_id
        JOIN raw.pages evidence_page ON evidence_page.id = evidence_section.page_id
        WHERE r.context_key = $1
          AND ($3::text IS NULL OR (
              evidence_section.tenant_id = $3 AND evidence_page.tenant_id = $3
          ))
          AND ($4::text[] IS NULL OR r.source_key = ANY($4::text[]))
          AND r.status = 'verified'
          AND COALESCE(r.publish_admissibility, 'not_admissible') = 'admissible'
          AND (r.effective_from IS NULL OR r.effective_from <= CURRENT_DATE)
          AND (r.effective_to IS NULL OR r.effective_to >= CURRENT_DATE)
          AND COALESCE(r.freshness_class, 'unknown') = 'fresh'
          AND COALESCE(r.completeness_class, 'unknown') = 'complete'
          AND COALESCE(r.params->>'conditions_key', '') = ''
          AND s.source_key IS NOT NULL
          AND s.status = 'active'
          AND r.source_key IS NOT NULL
          AND r.source_key <> ''
          AND r.evidence_section_id IS NOT NULL
          AND COALESCE(r.evidence_quote, '') <> ''
          AND COALESCE(r.source_snapshot_hash, '') <> ''
          -- A legacy verified row must not bypass its original candidate
          -- applicability by simply lacking a profile binding.
          AND (
              r.rule_candidate_id IS NULL
              OR EXISTS (
                  SELECT 1
                  FROM extracted.rule_candidates c
                  WHERE c.rule_candidate_id = r.rule_candidate_id
                    AND ($3::text IS NULL OR c.tenant_id = $3)
                    AND c.applies_to_profiles = '[]'::jsonb
                    AND c.epistemic_status IN ('verified', 'structured')
                    AND COALESCE(c.params->>'conditions_key', '') = ''
                    AND btrim(c.conditions_raw) = ''
                    AND btrim(c.exceptions_raw) = ''
                    AND c.alternatives = '[]'::jsonb
                    AND (
                        c.scope = '{}'::jsonb
                        OR (
                            -- The requested profile itself must match the
                            -- original verified source scope, not merely
                            -- some other profile binding on the same rule.
                            c.scope = jsonb_build_object('applicant_profile', $2)
                            AND EXISTS (
                                SELECT 1
                                FROM verified.rule_instance_profiles rp_scope
                                WHERE rp_scope.rule_instance_id = r.rule_instance_id
                                  AND rp_scope.profile_key = $2
                                  -- Include non-applying/conditional bindings
                                  -- for the resolver to report explicit
                                  -- exclusion/HITL diagnostics, never to
                                  -- publish them as applicable.
                            )
                        )
                    )
              )
          )
        ORDER BY r.role_type, r.rule_instance_id
        "#,
    )
    .bind(context_key.to_owned())
    .bind(applicant_profile.to_owned())
    .bind(tenant_id.map(str::to_owned))
    .bind(current_sources)
    .fetch_all(executor)
    .await
    .map_err(classify_sqlx)?;

    let mut candidates = Vec::new();
    let mut semantic_key_by_id = BTreeMap::<String, (String, String)>::new();
    for row in rows {
        let rule_instance_id: String = row.get("rule_instance_id");
        let has_profile_overrides: bool = row.get("has_profile_overrides");
        let has_apply_profile: bool = row.get("has_apply_profile");
        let has_conditional_profile: bool = row.get("has_conditional_profile");
        let has_exclude_profile: bool = row.get("has_exclude_profile");
        let has_waive_exception: bool = row.get("has_waive_exception");
        let has_remove_exception: bool = row.get("has_remove_exception");
        let has_replace_exception: bool = row.get("has_replace_exception");
        let has_add_requirement_exception: bool = row.get("has_add_requirement_exception");
        let has_unresolved_exception_conditions: bool =
            row.get("has_unresolved_exception_conditions");
        let params: Json<serde_json::Value> = row.get("params");
        let role_type: String = row.get("role_type");
        let concept_key: String = row.get("concept_key");
        semantic_key_by_id.insert(rule_instance_id.clone(), (role_type.clone(), concept_key));
        let concept_label: String = row.get("concept_label");
        let source_type: String = row.get("source_type");
        let trust_level: i32 = row.get("trust_level");
        let source_tier = match (source_type.as_str(), trust_level) {
            ("government", _) | (_, 5) => "official",
            ("vfs", _) | (_, 4) => "regulated_partner",
            ("internal", _) => "internal_verified",
            ("niche_agency", _) => "industry_reference",
            _ => "editorial_reference",
        };
        let effective_to = row
            .get::<Option<String>, _>("effective_to")
            .unwrap_or_default();
        let freshness_class: String = row.get("freshness_class");
        let support = SeoVerifiedFactSupportState {
            fragment_text: verified_support_fragment(&row.get::<String, _>("evidence_quote")),
            support_ref: rule_instance_id.clone(),
            role_type,
            source_label: row.get("source_label"),
            source_url: row.get("source_url"),
            source_tier: source_tier.to_string(),
            freshness_class,
            observed_at: row
                .get::<Option<String>, _>("effective_from")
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
                .push(applicability::SupportResolutionDiagnostic {
                    rule_instance_id,
                    reason_code: "overlapping_profile_and_global_truth".to_string(),
                    detail: json!({"applicant_profile": applicant_profile}),
                });
        }
    }
    Ok(resolution)
}

/// Independent read path. No execution_run row, runtime JSON write,
/// provider search, projection or Truth mutation. The role and context
/// checks plus evidence selection share one read-only consistent snapshot.
pub async fn read_verified_support(
    pool: &PgPool,
    request: &seo_domain::knowledge_operations::VerifiedSupportScopeV1,
) -> Result<seo_domain::knowledge_operations::VerifiedSupportResultV1, DomainError> {
    use seo_domain::knowledge_operations::{
        SupportResolutionReasonV1, VerifiedSupportDiagnosticV1, VerifiedSupportFactV1,
        VerifiedSupportResultV1,
    };

    let scope = request
        .validate()
        .map_err(|error| validation_failure(error.to_string()))?;
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    let current_sources: Option<Vec<String>> =
        sqlx::query_scalar("SELECT pipeline.verified_support_read_scope_v1($1,$2,$3,$4)")
            .bind(&request.tenant_id)
            .bind(&request.context_key)
            .bind(&scope.country_code)
            .bind(&scope.visa_type)
            .fetch_one(&mut *tx)
            .await
            .map_err(classify_sqlx)?;
    let current_sources = current_sources
        .ok_or_else(|| validation_failure("knowledge.verified_rules.load scope denied"))?;
    let profile_active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM kb.applicant_profiles WHERE profile_key=$1 AND status='active')",
    )
    .bind(&scope.applicant_profile)
    .fetch_one(&mut *tx)
    .await
    .map_err(classify_sqlx)?;
    if !profile_active {
        return Err(validation_failure("knowledge.verified_rules.load inactive profile"));
    }
    let as_of_date: String = sqlx::query_scalar("SELECT CURRENT_DATE::text")
        .fetch_one(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    let resolution = resolve_verified_fact_support(
        &mut *tx,
        &request.context_key,
        &scope.applicant_profile,
        Some(&request.tenant_id),
        Some(current_sources),
    )
    .await?;
    let diagnostics = |entries: Vec<applicability::SupportResolutionDiagnostic>| {
        entries
            .into_iter()
            .map(|entry| {
                Ok(VerifiedSupportDiagnosticV1 {
                    rule_instance_id: entry.rule_instance_id,
                    reason: SupportResolutionReasonV1::from_code(&entry.reason_code)
                        .map_err(|error| contract_violation(error.to_string()))?,
                })
            })
            .collect::<Result<Vec<_>, DomainError>>()
    };
    let result = VerifiedSupportResultV1 {
        scope: request.clone(),
        scope_signature: scope.scope_signature,
        as_of_date,
        facts: resolution
            .included
            .into_iter()
            .map(|fact| VerifiedSupportFactV1 {
                support_ref: fact.support_ref,
                role_type: fact.role_type,
                fragment_text: fact.fragment_text,
                source_label: fact.source_label,
                source_url: fact.source_url,
                source_tier: fact.source_tier,
                freshness_class: fact.freshness_class,
                observed_at: fact.observed_at,
                valid_until: fact.valid_until,
            })
            .collect(),
        excluded_rules: diagnostics(resolution.excluded_rules)?,
        unresolved_rules: diagnostics(resolution.unresolved_rules)?,
        applied_overrides: diagnostics(resolution.applied_overrides)?,
    };
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(result)
}

pub async fn load_verified_support_bundle(
    pool: &PgPool,
    run_id: &str,
    context_key: &str,
    scope_signature: &str,
    applicant_profile: &str,
) -> Result<Vec<SeoVerifiedFactSupportState>, DomainError> {
    non_empty(context_key, "context_key")?;
    non_empty(scope_signature, "scope_signature")?;
    let normalized_profile = validate_applicant_profile_reference(pool, applicant_profile).await?;
    let resolution =
        resolve_verified_fact_support(pool, context_key, &normalized_profile, None, None).await?;
    let support_count = resolution.included.len();
    let supports = resolution.included;
    let excluded_rule_count = resolution.excluded_rules.len();
    let excluded_rules = resolution
        .excluded_rules
        .iter()
        .map(|diagnostic| {
            json!({
                "rule_instance_id": diagnostic.rule_instance_id,
                "reason_code": diagnostic.reason_code,
                "detail": diagnostic.detail,
            })
        })
        .collect::<Vec<_>>();
    let unresolved_rule_count = resolution.unresolved_rules.len();
    let unresolved_rules = resolution
        .unresolved_rules
        .iter()
        .map(|diagnostic| {
            json!({
                "rule_instance_id": diagnostic.rule_instance_id,
                "reason_code": diagnostic.reason_code,
                "detail": diagnostic.detail,
            })
        })
        .collect::<Vec<_>>();
    let applied_override_count = resolution.applied_overrides.len();
    let applied_overrides = resolution
        .applied_overrides
        .iter()
        .map(|diagnostic| {
            json!({
                "rule_instance_id": diagnostic.rule_instance_id,
                "reason_code": diagnostic.reason_code,
                "detail": diagnostic.detail,
            })
        })
        .collect::<Vec<_>>();
    upsert_runtime_json_blob(
        pool,
        run_id,
        "verified_support_bundle",
        "alegria.temporal.v1.SeoVerifiedSupportBundleJson",
        &json!({
            "context_key": context_key,
            "scope_signature": scope_signature,
            "applicant_profile": normalized_profile,
            "support_count": support_count,
            "bundle_state": if support_count == 0 { "empty_bootstrap_candidate" } else { "ready" },
            "supports": supports.clone(),
            "excluded_rule_count": excluded_rule_count,
            "excluded_rules": excluded_rules,
            "unresolved_rule_count": unresolved_rule_count,
            "unresolved_rules": unresolved_rules,
            "applied_override_count": applied_override_count,
            "applied_overrides": applied_overrides,
        }),
    )
    .await?;
    Ok(supports)
}

pub async fn resolve_rebuild_impacts(
    pool: &PgPool,
    changed_truth_keys: &[String],
) -> Result<BTreeMap<String, Value>, DomainError> {
    if changed_truth_keys.is_empty() {
        return Ok(BTreeMap::new());
    }

    let truth_support_refs = changed_truth_keys
        .iter()
        .map(|key| {
            key.strip_prefix("verified.rule_instance:")
                .or_else(|| key.strip_prefix("truth_support:"))
                .unwrap_or(key.as_str())
                .to_string()
        })
        .collect::<Vec<_>>();
    let blueprint_refs = changed_truth_keys
        .iter()
        .filter_map(|key| {
            key.strip_prefix("site.page_blueprint:")
                .or_else(|| key.strip_prefix("blueprint:"))
        })
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let template_refs = changed_truth_keys
        .iter()
        .filter_map(|key| {
            key.strip_prefix("site.section_template:")
                .or_else(|| key.strip_prefix("template:"))
        })
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let serp_query_refs = changed_truth_keys
        .iter()
        .filter_map(|key| {
            key.strip_prefix("serp.query:")
                .or_else(|| key.strip_prefix("serp_pattern:"))
        })
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let source_refs = changed_truth_keys
        .iter()
        .filter_map(|key| {
            key.strip_prefix("source_key:")
                .or_else(|| key.strip_prefix("source:"))
                .or_else(|| key.strip_prefix("raw.source:"))
        })
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let navigation_refs = changed_truth_keys
        .iter()
        .filter_map(|key| {
            key.strip_prefix("navigation_state:")
                .or_else(|| key.strip_prefix("nav_state:"))
                .or_else(|| key.strip_prefix("site.navigation:"))
        })
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let keyword_cluster_refs = if serp_query_refs.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"
            SELECT cluster_key
            FROM site.keyword_clusters
            WHERE seed_keyword = ANY($1)
            "#,
        )
        .bind(&serp_query_refs)
        .fetch_all(pool)
        .await
        .map_err(classify_sqlx)?
        .into_iter()
        .map(|row| row.get::<String, _>("cluster_key"))
        .collect::<Vec<_>>()
    };

    let rows = sqlx::query(
        r#"
        SELECT page_node_key, dependency_type, dependency_ref, reason_package
        FROM monitoring.seo_rebuild_dependencies
        WHERE status = 'active'
          AND (
            (dependency_type = 'truth_support' AND dependency_ref = ANY($1))
            OR (dependency_type = 'blueprint' AND dependency_ref = ANY($2))
            OR (dependency_type = 'section_template' AND dependency_ref = ANY($3))
            OR (dependency_type = 'serp_query' AND dependency_ref = ANY($4))
            OR (dependency_type = 'keyword_cluster' AND dependency_ref = ANY($5))
            OR (dependency_type = 'source_provenance' AND dependency_ref = ANY($6))
            OR (dependency_type = 'navigation_state' AND dependency_ref = ANY($7))
          )
        ORDER BY page_node_key, dependency_type, dependency_ref
        "#,
    )
    .bind(&truth_support_refs)
    .bind(&blueprint_refs)
    .bind(&template_refs)
    .bind(&serp_query_refs)
    .bind(&keyword_cluster_refs)
    .bind(&source_refs)
    .bind(&navigation_refs)
    .fetch_all(pool)
    .await
    .map_err(classify_sqlx)?;

    let mut impacted = BTreeMap::<String, Value>::new();
    for row in rows {
        let page_node_key: String = row.get("page_node_key");
        let dependency_type: String = row.get("dependency_type");
        let dependency_ref: String = row.get("dependency_ref");
        let reason_package: Json<Value> = row.get("reason_package");
        impacted
            .entry(page_node_key)
            .and_modify(|reason| {
                if let Some(reasons) = reason
                    .get_mut("matched_dependencies")
                    .and_then(Value::as_array_mut)
                {
                    reasons.push(json!({
                        "dependency_type": dependency_type,
                        "dependency_ref": dependency_ref,
                    }));
                }
            })
            .or_insert(json!({
                "matched_dependencies": [{
                    "dependency_type": dependency_type,
                    "dependency_ref": dependency_ref,
                }],
                "seed_reason_package": reason_package.0,
            }));
    }
    Ok(impacted)
}
