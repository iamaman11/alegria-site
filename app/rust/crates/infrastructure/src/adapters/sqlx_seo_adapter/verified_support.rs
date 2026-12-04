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
        postgres_store::verified_support::resolve_verified_fact_support(
            pool, context_key, &normalized_profile,
        ).await?;
    let support_count = resolution.included.len();
    let supports = resolution.included.into_iter().map(|fact| SeoVerifiedFactSupportState {
        support_ref: fact.support_ref,
        role_type: fact.role_type,
        fragment_text: fact.fragment_text,
        source_label: fact.source_label,
        source_url: fact.source_url,
        source_tier: fact.source_tier,
        freshness_class: fact.freshness_class,
        observed_at: fact.observed_at,
        valid_until: fact.valid_until,
    }).collect::<Vec<_>>();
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
