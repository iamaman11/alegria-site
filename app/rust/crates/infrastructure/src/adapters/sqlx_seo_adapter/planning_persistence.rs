pub async fn upsert_seo_site_build_input(
    pool: &PgPool,
    input: &SeoSiteBuildInputPayload,
) -> Result<(), DomainError> {
    let uuid = Uuid::parse_str(&input.run_id)
        .map_err(|e| contract_violation(format!("invalid run_id uuid: {e}")))?;
    non_empty(&input.context_key, "context_key")?;
    let scope = input
        .scope
        .as_ref()
        .ok_or_else(|| validation_failure("SeoSiteBuildInputPayload.scope is required"))?;
    let validated_scope = seo_steps::seo_identity::derive_scope_from_payload(scope)?;
    validate_applicant_profile_reference(pool, &validated_scope.applicant_profile).await?;
    let payload_bytes = input.encode_payload_bytes()?;
    let payload_hash = primitives::hash::blake3_hex(&payload_bytes);
    // The input payload is the only durable source for the registered run.
    // Never commit a runnable execution_run without its matching input blob.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;

    sqlx::query(
        r#"
        INSERT INTO pipeline.execution_runs
            (run_id, workflow_run_id, workflow_type, context_key, status)
        VALUES ($1, $2, 'seo_site_build', $3, 'created')
        ON CONFLICT (run_id) DO UPDATE
        SET workflow_run_id = EXCLUDED.workflow_run_id,
            workflow_type   = EXCLUDED.workflow_type,
            context_key     = EXCLUDED.context_key,
            -- Registration replay is not a workflow-state transition. In
            -- particular, a completed/failed or HITL run must never be reset
            -- to 'created' just because the input is stored again.
            status          = pipeline.execution_runs.status,
            updated_at      = now()
        "#,
    )
    .bind(uuid)
    .bind(&input.run_id)
    .bind(&input.context_key)
    .execute(&mut *tx)
    .await
    .map_err(classify_sqlx)?;

    sqlx::query(
        r#"
        INSERT INTO pipeline.execution_run_blobs
            (run_id, field_name, payload_type, schema_version, payload_bytes, payload_hash)
        VALUES ($1, 'input_payload', $2, $3, $4, $5)
        ON CONFLICT (run_id, field_name) DO UPDATE
        SET payload_type    = EXCLUDED.payload_type,
            schema_version  = EXCLUDED.schema_version,
            payload_bytes   = EXCLUDED.payload_bytes,
            payload_hash    = EXCLUDED.payload_hash,
            updated_at      = now()
        "#,
    )
    .bind(uuid)
    .bind(SeoSiteBuildInputPayload::payload_type())
    .bind(SeoSiteBuildInputPayload::schema_version())
    .bind(payload_bytes)
    .bind(payload_hash)
    .execute(&mut *tx)
    .await
    .map_err(classify_sqlx)?;

    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_serp_ingest_output(
    pool: &PgPool,
    input: &SerpIngestInputPayload,
    output: &SerpIngestOutputPayload,
) -> Result<(), DomainError> {
    let fallback_scope_signature = input
        .scope
        .as_ref()
        .map(|scope| scope.scope_signature.as_str())
        .filter(|scope| !scope.trim().is_empty())
        .unwrap_or("default");
    let scope = scope_fields(input.scope.as_ref(), fallback_scope_signature);
    let query_batch_key = if output.query_batch_key.trim().is_empty() {
        &input.query_batch_key
    } else {
        &output.query_batch_key
    };
    non_empty(query_batch_key, "query_batch_key")?;
    // A query batch and all its raw snapshots form one acquired result.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;

    sqlx::query(
        r#"
        INSERT INTO serp.query_batches
            (query_batch_key, scope_signature, market, locale, source_system, batch_version, status)
        VALUES ($1, $2, $3, $4, 'temporal_serp_ingest', 1, $5)
        ON CONFLICT (query_batch_key) DO UPDATE
        SET scope_signature = EXCLUDED.scope_signature,
            market          = EXCLUDED.market,
            locale          = EXCLUDED.locale,
            status          = EXCLUDED.status,
            updated_at      = now()
        "#,
    )
    .bind(query_batch_key)
    .bind(&scope.scope_signature)
    .bind(&scope.market)
    .bind(&scope.locale)
    .bind(&output.status)
    .execute(&mut *tx)
    .await
    .map_err(classify_sqlx)?;

    for (idx, query) in input.queries.iter().enumerate() {
        if query.trim().is_empty() {
            continue;
        }
        let job_id = format!("seo-query-{:04}", idx + 1);
        sqlx::query(
            r#"
            INSERT INTO serp.raw_snapshots
                (run_id, job_id, query, recorded_at, raw_result)
            VALUES ($1, $2, $3, now(), $4)
            ON CONFLICT (run_id, job_id) DO UPDATE
            SET query       = EXCLUDED.query,
                recorded_at = EXCLUDED.recorded_at,
                raw_result  = EXCLUDED.raw_result
            "#,
        )
        .bind(&input.run_id)
        .bind(job_id)
        .bind(query.trim())
        .bind(Json(json!({
            "query": query.trim(),
            "query_batch_key": query_batch_key,
            "source_system": "seo_site_build_input",
        })))
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    }
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_serp_normalize_output(
    pool: &PgPool,
    input: &SerpNormalizeInputPayload,
    output: &SerpNormalizeOutputPayload,
) -> Result<(), DomainError> {
    let fallback_scope_signature = if output.scope_signature.trim().is_empty() {
        "default"
    } else {
        &output.scope_signature
    };
    let scope = scope_fields(input.scope.as_ref(), fallback_scope_signature);
    let query_batch_key = output
        .serp_patterns
        .first()
        .and_then(|p| blank_as_none(&p.query_batch_key))
        .or_else(|| blank_as_none(&input.query_batch_key))
        .ok_or_else(|| validation_failure("SEO persistence requires query_batch_key"))?;
    // The SERP batch, patterns, observations, editorial review tasks and
    // downstream projections must never become mutually inconsistent.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;

    sqlx::query(
        r#"
        INSERT INTO serp.query_batches
            (query_batch_key, scope_signature, market, locale, source_system, batch_version, status)
        VALUES ($1, $2, $3, $4, 'temporal_serp_normalize', 1, 'done')
        ON CONFLICT (query_batch_key) DO UPDATE
        SET scope_signature = EXCLUDED.scope_signature,
            market          = EXCLUDED.market,
            locale          = EXCLUDED.locale,
            status          = EXCLUDED.status,
            updated_at      = now()
        "#,
    )
    .bind(query_batch_key)
    .bind(&scope.scope_signature)
    .bind(&scope.market)
    .bind(&scope.locale)
    .execute(&mut *tx)
    .await
    .map_err(classify_sqlx)?;

    let mut projection_events = Vec::new();
    for pattern in &output.serp_patterns {
        non_empty(&pattern.serp_pattern_key, "serp_pattern_key")?;
        non_empty(&pattern.query, "serp_pattern.query")?;
        sqlx::query(
            r#"
            INSERT INTO serp.serp_patterns
                (serp_pattern_key, query_batch_key, scope_signature, query, pattern_type,
                 dominant_intent, reliability_score, evidence_ref, pattern_version, status)
            VALUES ($1, $2, $3, $4, $5, $6, $7::numeric, $8, 'seo_serp_pattern@1', $9)
            ON CONFLICT (serp_pattern_key) DO UPDATE
            SET query_batch_key   = EXCLUDED.query_batch_key,
                scope_signature   = EXCLUDED.scope_signature,
                query             = EXCLUDED.query,
                pattern_type      = EXCLUDED.pattern_type,
                dominant_intent   = EXCLUDED.dominant_intent,
                reliability_score = EXCLUDED.reliability_score,
                evidence_ref      = EXCLUDED.evidence_ref,
                status            = EXCLUDED.status,
                updated_at        = now()
            "#,
        )
        .bind(&pattern.serp_pattern_key)
        .bind(&pattern.query_batch_key)
        .bind(&pattern.scope_signature)
        .bind(&pattern.query)
        .bind(&pattern.pattern_type)
        .bind(&pattern.dominant_intent)
        .bind(pattern.reliability_score)
        .bind(blank_as_none(&pattern.evidence_ref))
        .bind(&pattern.status)
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;

        sqlx::query(
            r#"
            INSERT INTO serp.serp_pattern_observations
                (observation_key, serp_pattern_key, observed_at, observation_payload)
            VALUES ($1, $2, now(), $3)
            ON CONFLICT (observation_key) DO UPDATE
            SET observation_payload = EXCLUDED.observation_payload,
                observed_at = now()
            "#,
        )
        .bind(seo_domain::artifact_identity::seo_artifact_key(
            "serp_pattern_observation",
            &[
                &pattern.serp_pattern_key,
                &pattern.query_batch_key,
                &pattern.query,
            ],
        ))
        .bind(&pattern.serp_pattern_key)
        .bind(Json(json!({
            "query": pattern.query,
            "pattern_type": pattern.pattern_type,
            "dominant_intent": pattern.dominant_intent,
            "status": pattern.status,
            "evidence_ref": pattern.evidence_ref,
        })))
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;

        if pattern.status == "partial" {
            // HITL review is a durable human decision for a specific observed
            // revision. Temporal replay must not reopen a resolved task; a
            // new run or changed source observation is a new review reason.
            let source_revision = primitives::hash::content_hash_v1(
                &json!({
                    "run_id": input.run_id,
                    "serp_pattern_key": pattern.serp_pattern_key,
                    "query": pattern.query,
                    "pattern_type": pattern.pattern_type,
                    "dominant_intent": pattern.dominant_intent,
                    "reliability_score": pattern.reliability_score,
                    "evidence_ref": pattern.evidence_ref,
                    "status": pattern.status,
                })
                .to_string(),
            );
            sqlx::query(
                r#"
                INSERT INTO site.seo_hitl_tasks
                    (task_key, task_type, queue_state, first_owner_role, current_owner_role,
                     scope_signature, blocking_step_name, blocking_execution_key,
                     severity, decision_payload, audit_log_payload)
                VALUES ($1, 'unsafe_serp_pattern', 'open', 'seo_ops', 'seo_ops',
                        $2, 'serp_normalize', $3, 'important', $4, $5)
                ON CONFLICT (task_key) DO UPDATE
                SET queue_state = 'open',
                    decision_payload = EXCLUDED.decision_payload,
                    updated_at = now()
                WHERE site.seo_hitl_tasks.decision_payload->>'source_revision'
                      IS DISTINCT FROM EXCLUDED.decision_payload->>'source_revision'
                "#,
            )
            .bind(seo_domain::artifact_identity::seo_artifact_key(
                "seo_hitl_task",
                &[
                    &pattern.serp_pattern_key,
                    "unsafe_serp_pattern",
                    "serp_normalize@1",
                ],
            ))
            .bind(&pattern.scope_signature)
            .bind(&pattern.serp_pattern_key)
            .bind(Json(json!({
                "query": pattern.query,
                "dominant_intent": pattern.dominant_intent,
                "reliability_score": pattern.reliability_score,
                "source_revision": source_revision,
            })))
            .bind(Json(json!([{
                "event": "unsafe_serp_pattern_detected",
                "query": pattern.query,
            }])))
            .execute(&mut *tx)
            .await
            .map_err(classify_sqlx)?;
        }

        projection_events.push(seo_graph_projection_event_with_revision(
            "serp_pattern",
            &pattern.serp_pattern_key,
            &pattern.scope_signature,
            &format!(
                "{}|{}|{}|{}|{}",
                query_batch_key,
                pattern.query,
                pattern.pattern_type,
                pattern.dominant_intent,
                pattern.status
            ),
        ));
        projection_events.push(seo_qdrant_projection_event(
            &input.run_id,
            "seo_serp_patterns",
            "serp_pattern",
            &pattern.serp_pattern_key,
            &pattern.scope_signature,
            &format!(
                "{} {} {} {}",
                pattern.query, pattern.pattern_type, pattern.dominant_intent, pattern.status
            ),
            HashMap::from([
                ("query_batch_key".to_string(), query_batch_key.to_string()),
                ("query".to_string(), pattern.query.clone()),
                ("pattern_type".to_string(), pattern.pattern_type.clone()),
                (
                    "dominant_intent".to_string(),
                    pattern.dominant_intent.clone(),
                ),
                ("status".to_string(), pattern.status.clone()),
            ]),
        ));
    }

    emit_projection_events_for_run_in_tx(&mut tx, &input.run_id, projection_events).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_opportunity_build_output(
    pool: &PgPool,
    input: &OpportunityBuildInputPayload,
    output: &OpportunityBuildOutputPayload,
) -> Result<OpportunityBuildOutputPayload, DomainError> {
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    let canonical = persist_opportunity_build_output_in_tx(&mut tx, input, output).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(canonical)
}

/// Same canonical persistence operation, with transaction ownership delegated
/// to a larger site reconcile. Do not commit an individual planning step if
/// another member of the same reconcile can still fail.
pub async fn persist_opportunity_build_output_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &OpportunityBuildInputPayload,
    output: &OpportunityBuildOutputPayload,
) -> Result<OpportunityBuildOutputPayload, DomainError> {
    let fallback_scope_signature = input
        .scope
        .as_ref()
        .and_then(|s| blank_as_none(&s.scope_signature))
        .unwrap_or("default");
    let scope = scope_fields(input.scope.as_ref(), fallback_scope_signature);

    // Technical SERP family keys can change between retained-corpus passes.
    // The existing natural-key owner must survive: page nodes and graph edges
    // may already reference it. Resolve before persisting *and* before handing
    // the output to downstream IA, rather than weakening the UNIQUE constraint.
    let mut canonical = output.clone();
    for cluster in &mut canonical.keyword_clusters {
        non_empty(&cluster.cluster_key, "cluster_key")?;
        non_empty(&cluster.seed_keyword, "seed_keyword")?;
        let existing: Vec<String> = sqlx::query_scalar(
            r#"
            SELECT cluster_key FROM site.keyword_clusters
            WHERE market = $1 AND locale = $2
              AND country_code IS NOT DISTINCT FROM $3
              AND visa_type IS NOT DISTINCT FROM $4
              AND applicant_profile IS NOT DISTINCT FROM $5
              AND seed_keyword = $6 AND cluster_version = $7
            ORDER BY cluster_key LIMIT 2
            "#,
        )
        .bind(&scope.market)
        .bind(&scope.locale)
        .bind(&scope.country_code)
        .bind(&scope.visa_type)
        .bind(&scope.applicant_profile)
        .bind(&cluster.seed_keyword)
        .bind(cluster.cluster_version as i32)
        .fetch_all(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        if existing.len() > 1 {
            return Err(contract_violation(
                "ambiguous existing keyword natural owner; refuse to reassign references",
            ));
        }
        if let Some(owner_key) = existing.first() {
            cluster.cluster_key = owner_key.clone();
        }
    }

    let mut projection_events = Vec::new();
    for cluster in &canonical.keyword_clusters {
        non_empty(&cluster.cluster_key, "cluster_key")?;
        non_empty(&cluster.seed_keyword, "seed_keyword")?;
        let cluster_scope = if cluster.scope_signature.trim().is_empty() {
            &scope.scope_signature
        } else {
            &cluster.scope_signature
        };
        sqlx::query(
            r#"
            INSERT INTO site.keyword_clusters
                (cluster_key, scope_signature, market, locale, country_code, visa_type,
                 applicant_profile, seed_keyword, dominant_intent, cluster_version,
                 derivation_version, status, reason_payload, reason_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'seo_cluster@1', $11, $12, 'graph_planning@1')
            ON CONFLICT (cluster_key) DO UPDATE
            SET scope_signature   = EXCLUDED.scope_signature,
                market            = EXCLUDED.market,
                locale            = EXCLUDED.locale,
                country_code      = EXCLUDED.country_code,
                visa_type         = EXCLUDED.visa_type,
                applicant_profile = EXCLUDED.applicant_profile,
                seed_keyword      = EXCLUDED.seed_keyword,
                dominant_intent   = EXCLUDED.dominant_intent,
                cluster_version   = EXCLUDED.cluster_version,
                reason_payload    = EXCLUDED.reason_payload,
                reason_version    = EXCLUDED.reason_version,
                status            = EXCLUDED.status,
                updated_at        = now()
            "#,
        )
        .bind(&cluster.cluster_key)
        .bind(cluster_scope)
        .bind(&scope.market)
        .bind(&scope.locale)
        .bind(&scope.country_code)
        .bind(&scope.visa_type)
        .bind(&scope.applicant_profile)
        .bind(&cluster.seed_keyword)
        .bind(&cluster.dominant_intent)
        .bind(cluster.cluster_version as i32)
        .bind(&cluster.status)
        .bind(Json(graph_reason_payload(
            &cluster.reason_code,
            &cluster.topic_keys,
            &cluster.triple_refs,
            &cluster.support_refs,
            cluster.graph_confidence,
        )))
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "keyword_cluster",
            &cluster.cluster_key,
            cluster_scope,
            &format!(
                "{}|{}|{}|{}",
                cluster.seed_keyword,
                cluster.dominant_intent,
                cluster.status,
                cluster.cluster_version
            ),
        ));
        projection_events.push(seo_qdrant_projection_event(
            &input.run_id,
            "seo_keyword_clusters_4",
            "keyword_cluster",
            &cluster.cluster_key,
            cluster_scope,
            &format!(
                "{} {} {} {}",
                cluster.seed_keyword, cluster.dominant_intent, cluster.status, cluster.cluster_key
            ),
            HashMap::from([
                ("seed_keyword".to_string(), cluster.seed_keyword.clone()),
                (
                    "dominant_intent".to_string(),
                    cluster.dominant_intent.clone(),
                ),
                ("status".to_string(), cluster.status.clone()),
            ]),
        ));
    }

    for pattern in &input.serp_patterns {
        if pattern.query.trim().is_empty() {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO serp.opportunity_candidates
                (opportunity_key, scope_signature, query_batch_key, serp_pattern_key,
                 seed_keyword, dominant_intent, opportunity_score, recommended_action,
                 status, scoring_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7::numeric,
                    'create_or_refresh_page', 'candidate', 'seo_opportunity@1')
            ON CONFLICT (opportunity_key) DO UPDATE
            SET opportunity_score = EXCLUDED.opportunity_score,
                recommended_action = EXCLUDED.recommended_action,
                status = EXCLUDED.status,
                updated_at = now()
            "#,
        )
        .bind(seo_domain::artifact_identity::seo_artifact_key(
            "opportunity",
            &[
                &pattern.scope_signature,
                &pattern.query,
                &pattern.dominant_intent,
                "seo_opportunity@1",
            ],
        ))
        .bind(&pattern.scope_signature)
        .bind(blank_as_none(&pattern.query_batch_key))
        .bind(blank_as_none(&pattern.serp_pattern_key))
        .bind(&pattern.query)
        .bind(&pattern.dominant_intent)
        .bind(pattern.reliability_score)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
    }

    for gap in &output.content_gaps {
        use seo_domain::artifact_identity::ContentGapDetector;
        non_empty(&gap.content_gap_key, "content_gap_key")?;
        non_empty(&gap.scope_signature, "gap scope_signature")?;
        non_empty(&gap.missing_topic, "gap missing_topic")?;
        let detector = ContentGapDetector::from_reason(&gap.reason_code)
            .ok_or_else(|| contract_violation("unknown content gap detector"))?;
        if !detector.valid_owner(&gap.page_node_key) {
            return Err(contract_violation("content gap detector has invalid owner"));
        }
        // The natural identity is the authority, including NULL page ownership.
        // A migrated legacy record retains its original projection identity.
        let canonical_key = detector.key(&gap.scope_signature, &gap.page_node_key, &gap.missing_topic);
        let persisted_key: String = sqlx::query_scalar(
            r#"
            INSERT INTO site.content_gaps
                (content_gap_key, scope_signature, page_node_key, missing_topic,
                 severity, detector_version, status, reason_payload, reason_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'graph_planning@1')
            ON CONFLICT (scope_signature, page_node_key, missing_topic, detector_version) DO UPDATE
            SET severity      = EXCLUDED.severity,
                reason_payload = EXCLUDED.reason_payload,
                reason_version = EXCLUDED.reason_version,
                status        = EXCLUDED.status,
                updated_at    = now()
            RETURNING content_gap_key
            "#,
        )
        .bind(&canonical_key)
        .bind(&gap.scope_signature)
        .bind(blank_as_none(&gap.page_node_key))
        .bind(&gap.missing_topic)
        .bind(&gap.severity)
        .bind(detector.version())
        .bind(&gap.status)
        .bind(Json(graph_reason_payload(
            &gap.reason_code,
            &gap.topic_keys,
            &gap.triple_refs,
            &gap.support_refs,
            gap.graph_confidence,
        )))
        .fetch_one(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "content_gap",
            &persisted_key,
            &gap.scope_signature,
            &format!("{}|{}|{}", gap.missing_topic, gap.severity, gap.status),
        ));
        projection_events.push(seo_qdrant_projection_event(
            &input.run_id,
            "seo_content_gaps",
            "content_gap",
            &persisted_key,
            &gap.scope_signature,
            &format!("{} {} {}", gap.missing_topic, gap.severity, gap.status),
            HashMap::from([
                ("missing_topic".to_string(), gap.missing_topic.clone()),
                ("severity".to_string(), gap.severity.clone()),
                ("status".to_string(), gap.status.clone()),
            ]),
        ));
    }

    emit_projection_events_for_run_in_tx(tx, &input.run_id, projection_events).await?;
    Ok(canonical)
}

pub use postgres_store::planning_write::{
    persist_ia_build_output, persist_ia_build_output_in_tx, persist_link_recommend_output,
    persist_link_recommend_output_in_tx, retire_opaque_unpublished_plans,
    retire_opaque_unpublished_plans_in_tx,
};
