/// Pin only exact section bindings selected by the assembly plan. Never
/// resolve a historical template reference against today's mutable catalog.
fn assembled_section_template_bindings(
    output: &DraftAssembleOutputPayload,
) -> Result<Vec<Value>, DomainError> {
    let (Some(draft), Some(brief), Some(plan)) = (
        &output.draft,
        &output.editorial_brief,
        &output.content_block_plan,
    ) else {
        return Ok(Vec::new());
    };
    if brief.page_node_key != draft.page_node_key
        || brief.page_brief_key != draft.page_brief_key
        || plan.page_node_key != draft.page_node_key
        || plan.page_brief_key != draft.page_brief_key
    {
        return Err(validation_failure("section template provenance scope differs"));
    }
    let mut selected = BTreeMap::new();
    for item in &plan.items {
        if item.template_key.is_empty() {
            continue;
        }
        let mut matches = brief.section_templates.iter().filter(|binding| {
            binding.template_key == item.template_key && binding.section_role == item.section_role
        });
        let Some(binding) = matches.next() else {
            // An unbound plan key is not proof of a template revision.
            continue;
        };
        if matches.next().is_some() || binding.template_version == 0 {
            return Err(validation_failure("ambiguous section template provenance"));
        }
        // Heading and required are per-page choices, not template content.
        let mut definition = binding.clone();
        definition.heading.clear();
        definition.required = false;
        let hash = operation_protocol::owner_content_hash(&definition.encode_to_vec());
        selected.insert(
            (binding.template_key.clone(), binding.template_version, hash.clone()),
            json!({
                "template_key": binding.template_key,
                "template_version": binding.template_version,
                "content_hash": hash,
            }),
        );
    }
    Ok(selected.into_values().collect())
}

/// Preserve the actual support payload supplied to the editor, not a later
/// lookup of the mutable rule catalog. Unresolved references remain references.
fn assembled_support_evidence(
    output: &DraftAssembleOutputPayload,
) -> Result<Vec<Value>, DomainError> {
    let (Some(draft), Some(brief)) = (&output.draft, &output.editorial_brief) else {
        return Ok(Vec::new());
    };
    if brief.page_node_key != draft.page_node_key
        || brief.page_brief_key != draft.page_brief_key
        || brief.truth_snapshot_ref != draft.truth_snapshot_ref
    {
        return Err(validation_failure("support evidence scope differs"));
    }
    let used: BTreeSet<_> = draft
        .claim_ledger
        .iter()
        .flat_map(|claim| claim.support_refs.iter())
        .filter(|reference| !reference.trim().is_empty())
        .collect();
    let mut selected = BTreeMap::new();
    for support in &brief.verified_support {
        if !used.contains(&support.support_ref) {
            continue;
        }
        let hash = operation_protocol::owner_content_hash(&support.encode_to_vec());
        let value = json!({
            "support_ref": support.support_ref,
            "content_hash": hash,
            "support": support,
        });
        if let Some(previous) = selected.insert(support.support_ref.clone(), value.clone()) {
            if previous != value {
                return Err(validation_failure("conflicting editorial support evidence"));
            }
        }
    }
    Ok(selected.into_values().collect())
}

pub async fn persist_draft_assemble_output(
    pool: &PgPool,
    run_id: &str,
    output: &DraftAssembleOutputPayload,
) -> Result<(), DomainError> {
    let mut projection_events = Vec::new();
    non_empty(run_id, "run_id")?;
    // A draft, its support/dependency graph, runtime plan and projection
    // commands are one decision. Never expose a partly assembled page.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    if let Some(brief) = output.page_brief.as_ref() {
        non_empty(&brief.page_brief_key, "page_brief_key")?;
        sqlx::query(
            r#"
            INSERT INTO site.page_briefs
                (page_brief_key, page_node_key, blueprint_key, title, meta_description,
                 required_sections, required_links, evidence_manifest, brief_version, status)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (page_brief_key) DO UPDATE
            SET title            = EXCLUDED.title,
                meta_description = EXCLUDED.meta_description,
                status           = EXCLUDED.status,
                updated_at       = now()
            "#,
        )
        .bind(&brief.page_brief_key)
        .bind(&brief.page_node_key)
        .bind(&brief.blueprint_key)
        .bind(&brief.title)
        .bind(&brief.meta_description)
        .bind(Json(json!(brief.required_sections)))
        .bind(Json(json!(brief.required_links)))
        .bind(Json(json!({
            "truth_snapshot_ref": brief.truth_snapshot_ref,
            "metadata_obligations": brief.metadata_obligations.clone(),
            "target_audience": brief.target_audience.clone(),
            "goal": brief.goal.clone(),
            "editorial_brief_key": output
                .editorial_brief
                .as_ref()
                .map(|brief| brief.editorial_brief_key.clone())
                .unwrap_or_default(),
            "llm_request_key": output
                .llm_request
                .as_ref()
                .map(|request| request.request_key.clone())
                .unwrap_or_default(),
        })))
        .bind(brief.brief_version as i32)
        .bind(&brief.status)
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;

        let mut event = seo_graph_projection_event(
            "page_brief",
            &brief.page_brief_key,
            "",
        );
        event.run_id = run_id.to_string();
        projection_events.push(event);
    }

    if let Some(plan) = output.content_block_plan.as_ref() {
        upsert_runtime_blob_on_conn(&mut *tx, run_id, "content_block_plan", plan).await?;
    }

    if let Some(draft) = output.draft.as_ref() {
        non_empty(&draft.page_draft_key, "page_draft_key")?;
        let mut traceability_manifest = json!({
            "traceability_entries": draft.traceability_entries.clone(),
            "claim_ledger": draft.claim_ledger.clone(),
            "content_blocks": draft.content_blocks.clone(),
            "faq_json": draft.faq_json.clone(),
            "schema_markup_json": draft.schema_markup_json.clone(),
            "llm_provider_key": draft.llm_provider_key.clone(),
            "llm_model_key": draft.llm_model_key.clone(),
            "generation_request_key": draft.generation_request_key.clone(),
            "editorial_locale": draft.editorial_locale.clone(),
            "seo_title": output.page_brief.as_ref().map(|brief| brief.title.as_str()),
            "seo_meta_description": output.page_brief.as_ref().map(|brief| brief.meta_description.as_str()),
        });
        let section_templates = assembled_section_template_bindings(output)?;
        if !section_templates.is_empty() {
            traceability_manifest["section_template_bindings"] = json!(section_templates);
        }
        let support_evidence = assembled_support_evidence(output)?;
        if !support_evidence.is_empty() {
            traceability_manifest["support_evidence"] = json!(support_evidence);
        }
        let draft_write = sqlx::query(
            r#"
            INSERT INTO site.page_drafts
                (page_draft_key, page_node_key, page_brief_key, draft_revision,
                 body_markdown, traceability_manifest, qa_verdict, qa_blockers,
                 truth_snapshot_ref, assembly_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'seo_draft_assemble@4')
            ON CONFLICT (page_draft_key) DO UPDATE
            SET page_draft_key = EXCLUDED.page_draft_key
            WHERE site.page_drafts.page_node_key = EXCLUDED.page_node_key
              AND site.page_drafts.page_brief_key = EXCLUDED.page_brief_key
              AND site.page_drafts.draft_revision = EXCLUDED.draft_revision
              AND site.page_drafts.body_markdown = EXCLUDED.body_markdown
              AND site.page_drafts.traceability_manifest = EXCLUDED.traceability_manifest
              AND site.page_drafts.truth_snapshot_ref = EXCLUDED.truth_snapshot_ref
            "#,
        )
        .bind(&draft.page_draft_key)
        .bind(&draft.page_node_key)
        .bind(&draft.page_brief_key)
        .bind(draft.draft_revision as i32)
        .bind(&draft.body_markdown)
        .bind(Json(traceability_manifest))
        .bind(&draft.qa_verdict)
        .bind(Json(json!([])))
        .bind(&draft.truth_snapshot_ref)
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;

        if draft_write.rows_affected() != 1 {
            return Err(validation_failure(
                "immutable page draft changed during replay",
            ));
        }
        set_page_lifecycle_in_tx(&mut tx, &draft.page_node_key, "draft_ready", "draft_assembled")
            .await?;

        // One lookup for all support IDs, rather than one round trip for each
        // nested claim/support reference. Missing IDs simply have no source
        // provenance dependency, as before.
        let support_refs = draft
            .claim_ledger
            .iter()
            .flat_map(|claim| claim.support_refs.iter())
            .filter(|support_ref| !support_ref.trim().is_empty())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let source_keys = if support_refs.is_empty() {
            HashMap::new()
        } else {
            sqlx::query_as::<_, (String, String)>(
                r#"
                SELECT rule_instance_id, source_key
                FROM verified.rule_instances
                WHERE rule_instance_id = ANY($1)
                  AND source_key IS NOT NULL
                  AND source_key <> ''
                "#,
            )
            .bind(&support_refs)
            .fetch_all(&mut *tx)
            .await
            .map_err(classify_sqlx)?
            .into_iter()
            .collect::<HashMap<_, _>>()
        };

        for claim in &draft.claim_ledger {
            for support_ref in &claim.support_refs {
                if support_ref.trim().is_empty() {
                    continue;
                }
                sqlx::query(
                    r#"
                    INSERT INTO site.page_support_bindings
                        (page_support_binding_key, page_node_key, page_draft_key, support_ref,
                         source_section_key, fragment_kind, traceability_label)
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    ON CONFLICT (page_node_key, page_draft_key, support_ref, source_section_key, fragment_kind) DO UPDATE
                    SET traceability_label = EXCLUDED.traceability_label,
                        updated_at = now()
                    "#,
                )
                .bind(seo_domain::artifact_identity::seo_artifact_key(
                    "page_support_binding",
                    &[
                        &draft.page_node_key,
                        &draft.page_draft_key,
                        support_ref,
                        &claim.source_section_key,
                        &claim.claim_kind,
                    ],
                ))
                .bind(&draft.page_node_key)
                .bind(&draft.page_draft_key)
                .bind(support_ref)
                .bind(&claim.source_section_key)
                .bind(&claim.claim_kind)
                .bind(&claim.traceability_label)
                .execute(&mut *tx)
                .await
                .map_err(classify_sqlx)?;

                sqlx::query(
                    r#"
                    INSERT INTO monitoring.seo_rebuild_dependencies
                        (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                    VALUES ($1, $2, 'truth_support', $3, $4, 'active')
                    ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                    SET reason_package = EXCLUDED.reason_package,
                        status = EXCLUDED.status,
                        updated_at = now()
                    "#,
                )
                .bind(seo_domain::artifact_identity::seo_artifact_key(
                    "rebuild_dependency",
                    &[&draft.page_node_key, "truth_support", support_ref],
                ))
                .bind(&draft.page_node_key)
                .bind(support_ref)
                .bind(Json(json!({
                    "page_draft_key": draft.page_draft_key,
                    "source_section_key": claim.source_section_key,
                    "claim_kind": claim.claim_kind,
                    "traceability_label": claim.traceability_label,
                })))
                .execute(&mut *tx)
                .await
                .map_err(classify_sqlx)?;

                if let Some(source_key) = source_keys.get(support_ref) {
                    sqlx::query(
                        r#"
                        INSERT INTO monitoring.seo_rebuild_dependencies
                            (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                        VALUES ($1, $2, 'source_provenance', $3, $4, 'active')
                        ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                        SET reason_package = EXCLUDED.reason_package,
                            status = EXCLUDED.status,
                            updated_at = now()
                        "#,
                    )
                    .bind(seo_domain::artifact_identity::seo_artifact_key(
                        "rebuild_dependency",
                        &[&draft.page_node_key, "source_provenance", source_key],
                    ))
                    .bind(&draft.page_node_key)
                    .bind(source_key)
                    .bind(Json(json!({
                        "page_draft_key": draft.page_draft_key,
                        "support_ref": support_ref,
                        "source_section_key": claim.source_section_key,
                    })))
                    .execute(&mut *tx)
                    .await
                    .map_err(classify_sqlx)?;
                }
            }
        }

        if let Some(plan) = output.content_block_plan.as_ref() {
            for item in &plan.items {
                if item.template_key.trim().is_empty() {
                    continue;
                }
                sqlx::query(
                    r#"
                    INSERT INTO monitoring.seo_rebuild_dependencies
                        (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                    VALUES ($1, $2, 'section_template', $3, $4, 'active')
                    ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                    SET reason_package = EXCLUDED.reason_package,
                        status = EXCLUDED.status,
                        updated_at = now()
                    "#,
                )
                .bind(seo_domain::artifact_identity::seo_artifact_key(
                    "rebuild_dependency",
                    &[&draft.page_node_key, "section_template", &item.template_key],
                ))
                .bind(&draft.page_node_key)
                .bind(&item.template_key)
                .bind(Json(json!({
                    "page_draft_key": draft.page_draft_key,
                    "section_role": item.section_role,
                    "block_type": item.block_type,
                    "required": item.required,
                })))
                .execute(&mut *tx)
                .await
                .map_err(classify_sqlx)?;
            }
        }

        let mut event = seo_qdrant_projection_event(
            run_id,
            "editorial_topics_4",
            "page_draft",
            &draft.page_draft_key,
            "",
            &draft.body_markdown,
            HashMap::from([
                ("page_node_key".to_string(), draft.page_node_key.clone()),
                ("page_brief_key".to_string(), draft.page_brief_key.clone()),
                ("qa_verdict".to_string(), draft.qa_verdict.clone()),
                (
                    "truth_snapshot_ref".to_string(),
                    draft.truth_snapshot_ref.clone(),
                ),
            ]),
        );
        event.run_id = run_id.to_string();
        // The shared Qdrant projection owner hashes sorted, complete metadata
        // and body text. Same-run retry is stable; a new revision is distinct.
        projection_events.push(event);
    }

    super::sqlx_runtime_outbox_adapter::outbox_emit_many_in_tx(&mut tx, &projection_events)
        .await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

fn normalized_assembly_for_persistence(
    input: &DraftNormalizeInputPayload,
    output: &DraftNormalizeOutputPayload,
) -> DraftAssembleOutputPayload {
    // The normalization input contains the actual support and template
    // payloads. Do not lose that evidence when adapting to persistence.
    let editorial_brief = output.draft.as_ref().map(|draft| {
        contracts::generated::alegria::temporal::v1::EditorialBrief {
            page_node_key: draft.page_node_key.clone(),
            page_brief_key: draft.page_brief_key.clone(),
            truth_snapshot_ref: draft.truth_snapshot_ref.clone(),
            verified_support: input.verified_support.clone(),
            section_templates: input.section_templates.clone(),
            ..Default::default()
        }
    });
    DraftAssembleOutputPayload {
        page_brief: output.page_brief.clone(),
        draft: output.draft.clone(),
        editorial_brief,
        llm_request: None,
        content_block_plan: output.content_block_plan.clone(),
    }
}

pub async fn persist_draft_normalize_output(
    pool: &PgPool,
    input: &DraftNormalizeInputPayload,
    output: &DraftNormalizeOutputPayload,
) -> Result<(), DomainError> {
    upsert_runtime_blob(pool, &input.run_id, "draft_normalize_output", output).await?;
    let output_as_assemble = normalized_assembly_for_persistence(input, output);
    persist_draft_assemble_output(pool, &input.run_id, &output_as_assemble).await
}

pub async fn persist_content_contract_validate_output(
    pool: &PgPool,
    input: &ContentContractValidateInputPayload,
    output: &ContentContractValidateOutputPayload,
) -> Result<(), DomainError> {
    // The content contract is a per-run intermediate result, not a second QA
    // verdict. Keep it in the runtime blob; Draft QA alone owns the durable
    // page_drafts.qa_verdict/qa_blockers fields and their lifecycle transition.
    upsert_runtime_blob(pool, &input.run_id, "content_contract_validation", output).await
}

pub async fn persist_draft_qa_output(
    pool: &PgPool,
    input: &DraftQaInputPayload,
    output: &DraftQaOutputPayload,
) -> Result<(), DomainError> {
    let Some(draft) = input.draft.as_ref() else {
        return Err(validation_failure("draft_qa persistence requires draft"));
    };
    non_empty(&draft.page_draft_key, "page_draft_key")?;
    non_empty(&draft.page_node_key, "page_node_key")?;
    let lifecycle_state = seo_domain::draft_quality::review_lifecycle(
        &output.verdict,
        output.blocking_reasons.len(),
    )
    .ok_or_else(|| validation_failure("draft_qa verdict and blocking reasons must be consistent"))?;
    // The QA verdict, page lifecycle, audit failures and projection event are
    // one logical result: a failed late write must not expose half a QA run.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    // CMS and Draft QA use the same parent-before-draft lock order.
    let locked_page: Option<String> = sqlx::query_scalar(
        "SELECT page_node_key FROM site.page_nodes WHERE page_node_key=$1 FOR UPDATE",
    )
    .bind(&draft.page_node_key)
    .fetch_optional(&mut *tx)
    .await
    .map_err(classify_sqlx)?;
    if locked_page.is_none() {
        return Err(validation_failure("draft_qa persistence requires an existing page"));
    }
    // A native CMS review must never infer a complete normalized DTO from
    // the legacy QA label alone. Bind it only when the actual domain QA
    // agrees, all immutable draft fields match, and the persisted brief
    // owns the required roles. Unverified legacy QA labels cannot mint a
    // new native CMS proof. A failed/replaced QA clears the binding.
    let normalized_revision = if output.verdict == "publish_ready"
        && output.blocking_reasons.is_empty()
        && output.blockers.is_empty()
        && seo_steps::draft_qa_step::execute(input) == *output
    {
        let metadata: Option<(String, String)> = sqlx::query_as(
            r#"
            SELECT COALESCE(d.traceability_manifest->>'seo_title', b.title),
                   COALESCE(d.traceability_manifest->>'seo_meta_description', b.meta_description)
            FROM site.page_drafts d
            JOIN site.page_briefs b ON b.page_brief_key=d.page_brief_key
            JOIN site.page_nodes n ON n.page_node_key=d.page_node_key
            JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
            WHERE d.page_draft_key=$1 AND d.page_node_key=$2
              AND d.page_brief_key=$3 AND b.page_node_key=d.page_node_key
              AND d.body_markdown=$4 AND d.truth_snapshot_ref=$5
              AND d.draft_revision=$6 AND b.status='ready'
              AND b.required_sections=$7
              AND d.traceability_manifest->'content_blocks'=$8
              AND d.traceability_manifest->'claim_ledger'=$9
              AND d.traceability_manifest->'traceability_entries'=$10
              AND d.traceability_manifest->>'editorial_locale'=$11
              AND s.locale=$11 AND s.status='active'
              AND d.traceability_manifest->>'schema_markup_json'=$12
              AND d.traceability_manifest->>'llm_provider_key' IS DISTINCT FROM 'deterministic_fallback'
            FOR UPDATE OF d,b FOR SHARE OF s
            "#,
        )
        .bind(&draft.page_draft_key)
        .bind(&draft.page_node_key)
        .bind(&draft.page_brief_key)
        .bind(&draft.body_markdown)
        .bind(&draft.truth_snapshot_ref)
        .bind(draft.draft_revision as i32)
        .bind(Json(&input.expected_required_sections))
        .bind(Json(&draft.content_blocks))
        .bind(Json(&draft.claim_ledger))
        .bind(Json(&draft.traceability_entries))
        .bind(&draft.editorial_locale)
        .bind(&draft.schema_markup_json)
        .fetch_optional(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
        metadata.and_then(|(title, description)| {
            seo_steps::editorial_wire::normalized_revision_from_qa(input, &title, &description)
                .ok()
                .filter(|revision| revision.normalized.draft.body_markdown == draft.body_markdown)
                .map(Json)
        })
    } else {
        None
    };
    let updated_draft = sqlx::query(
        r#"
        UPDATE site.page_drafts
        SET qa_verdict  = $1,
            qa_blockers = $2,
            normalized_editorial_revision = $5,
            updated_at  = now()
        WHERE page_draft_key = $3 AND page_node_key = $4
        "#,
    )
    .bind(&output.verdict)
    .bind(Json(json!({
        "blocking_reasons": output.blocking_reasons,
        "blockers": output.blockers,
        "required_next_action": output.required_next_action,
    })))
    .bind(&draft.page_draft_key)
    .bind(&draft.page_node_key)
    .bind(normalized_revision)
    .execute(&mut *tx)
    .await
    .map_err(classify_sqlx)?;
    if updated_draft.rows_affected() != 1 {
        return Err(validation_failure(
            "draft_qa persistence requires an existing draft belonging to its page",
        ));
    }

    set_page_lifecycle_in_tx(&mut tx, &draft.page_node_key, lifecycle_state, "draft_qa").await?;

    for reason in &output.blocking_reasons {
        let quality_failure_key = seo_domain::artifact_identity::seo_artifact_key(
            "seo_quality_failure",
            &[&draft.page_draft_key, reason, "draft_qa@1"],
        );
        sqlx::query(
            r#"
            INSERT INTO monitoring.seo_quality_failures
                (quality_failure_key, page_draft_key, failure_type, severity, status, details)
            VALUES ($1, $2, $3, 'blocking', 'open', $4)
            ON CONFLICT (quality_failure_key) DO UPDATE
            SET status     = EXCLUDED.status,
                details    = EXCLUDED.details,
                updated_at = now()
            "#,
        )
        .bind(quality_failure_key)
        .bind(&draft.page_draft_key)
        .bind(reason)
        .bind(Json(json!({
            "verdict": output.verdict,
            "supported_claims": output.supported_claims,
            "unsupported_claims": output.unsupported_claims,
        })))
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    }

    let mut event = seo_qdrant_projection_event(
            &input.run_id,
            "editorial_topics_4",
            "page_draft",
            &draft.page_draft_key,
            "",
            &draft.body_markdown,
            HashMap::from([
                ("page_node_key".to_string(), draft.page_node_key.clone()),
                ("page_brief_key".to_string(), draft.page_brief_key.clone()),
                ("qa_verdict".to_string(), output.verdict.clone()),
                (
                    "truth_snapshot_ref".to_string(),
                    draft.truth_snapshot_ref.clone(),
                ),
                (
                    "supported_claims".to_string(),
                    output.supported_claims.to_string(),
                ),
                (
                    "unsupported_claims".to_string(),
                    output.unsupported_claims.to_string(),
                ),
                (
                    "blocking_reasons".to_string(),
                    output.blocking_reasons.join("|"),
                ),
            ]),
        );
    event.run_id = input.run_id.clone();
    super::sqlx_runtime_outbox_adapter::outbox_emit_many_in_tx(&mut tx, &[event]).await?;
    tx.commit().await.map_err(classify_sqlx)?;

    Ok(())
}

pub async fn persist_rebuild_detect_output(
    pool: &PgPool,
    input: &RebuildDetectRequest,
    output: &RebuildDetectResult,
) -> Result<(), DomainError> {
    if output.verdict != RebuildVerdict::RebuildRequired {
        return Ok(());
    }
    non_empty(&input.run_id, "run_id")?;

    let mut projection_events = Vec::new();
    let impact_by_page = resolve_rebuild_impacts(pool, &input.changed_truth_keys).await?;
    let output_impact_by_page = output
        .impacts
        .iter()
        .map(|impact| {
            (
                impact.page_node_key.clone(),
                (
                    impact.trigger_type.clone(),
                    impact.reason_package.clone(),
                    impact.priority,
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
    // A rebuild decision affects multiple pages and two queues. Commit every
    // page, lifecycle transition and projection event together or none.
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    // Stable, deduplicated page lock order also prevents two multi-page
    // rebuild runs from deadlocking when their impact lists are reversed.
    for page_node_key in output
        .impacted_page_node_keys
        .iter()
        .filter(|page| !page.trim().is_empty())
        .collect::<BTreeSet<_>>()
    {
        let changed_truth_key = input
            .changed_truth_keys
            .first()
            .map(String::as_str)
            .unwrap_or("truth_change");
        let (trigger_type, reason_package, priority) = output_impact_by_page
            .get(page_node_key)
            .cloned()
            .unwrap_or((
                rebuild::TRUTH_CHANGE.to_string(),
                rebuild::canonical_reason_package(rebuild::TRUTH_CHANGE, &input.changed_truth_keys),
                rebuild::trigger_priority(rebuild::TRUTH_CHANGE),
            ));
        let reason_package = if let Some(impact_reason) = impact_by_page.get(page_node_key) {
            let mut merged = reason_package;
            if let Some(matched) = impact_reason.get("matched_dependencies").cloned() {
                merged["matched_dependencies"] = matched;
            }
            if let Some(seed) = impact_reason.get("seed_reason_package").cloned() {
                merged["seed_reason_package"] = seed;
            }
            merged
        } else {
            reason_package
        };
        let rebuild_request_key = seo_domain::artifact_identity::seo_artifact_key(
            "seo_rebuild",
            &[
                page_node_key,
                &trigger_type,
                changed_truth_key,
                &input.run_id,
                "rebuild_detect@1",
            ],
        );
        // Keep lock order page -> backlog, consistent with page lifecycle
        // writers. A processed event must never republish a rebuild task or
        // move a completed page back to needs_rebuild on Temporal retry.
        let page_exists: Option<i64> = sqlx::query_scalar(
            "SELECT 1::bigint FROM site.page_nodes WHERE page_node_key = $1 FOR UPDATE",
        )
        .bind(page_node_key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
        if page_exists.is_none() {
            return Err(validation_failure(format!(
                "rebuild page_node not found: {page_node_key}"
            )));
        }
        let queued = sqlx::query(
            r#"
            INSERT INTO monitoring.seo_rebuild_backlog
                (rebuild_request_key, page_node_key, trigger_type, priority, status, reason)
            VALUES ($1, $2, $3, $4, 'queued', $5)
            ON CONFLICT (rebuild_request_key) DO UPDATE
                SET trigger_type = EXCLUDED.trigger_type,
                priority   = EXCLUDED.priority,
                reason     = EXCLUDED.reason,
                updated_at = now()
            WHERE monitoring.seo_rebuild_backlog.status = 'queued'
            "#,
        )
        .bind(rebuild_request_key)
        .bind(page_node_key)
        .bind(&trigger_type)
        .bind(priority)
        .bind(reason_package.to_string())
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
        if queued.rows_affected() == 0 {
            continue;
        }
        if let Some(lifecycle_state) = rebuild::lifecycle_state_for_trigger(&trigger_type) {
            set_page_lifecycle_in_tx(&mut tx, page_node_key, lifecycle_state, &trigger_type)
                .await?;
        }
        let mut event = seo_graph_projection_event("page_node", page_node_key, "");
        event.run_id = input.run_id.clone();
        // One durable projection per distinct change-run, not one forever per
        // page. Temporal replay of the same run keeps the exact same key.
        event.idempotency_key = primitives::hash::content_hash_v1(&format!(
            "rebuild_detect@1|{}|{}|{}",
            input.run_id, page_node_key, trigger_type
        ));
        projection_events.push(event);

        let global_rebuild_plan_key = seo_domain::artifact_identity::seo_artifact_key(
            "global_rebuild_plan",
            &[page_node_key, &trigger_type, changed_truth_key, &input.run_id],
        );
        sqlx::query(
            r#"
            INSERT INTO site.global_rebuild_plan
                (rebuild_plan_key, affected_page_node_key, trigger_type, priority, reason_payload, status)
            VALUES ($1, $2, $3, $4, $5, 'queued')
            ON CONFLICT (rebuild_plan_key) DO UPDATE
            SET affected_page_node_key = EXCLUDED.affected_page_node_key,
                trigger_type = EXCLUDED.trigger_type,
                priority = EXCLUDED.priority,
                reason_payload = EXCLUDED.reason_payload,
                updated_at = now()
            WHERE site.global_rebuild_plan.status = 'queued'
            "#,
        )
        .bind(global_rebuild_plan_key)
        .bind(page_node_key)
        .bind(&trigger_type)
        .bind(priority)
        .bind(Json(reason_package.clone()))
        .execute(&mut *tx)
        .await
        .map_err(classify_sqlx)?;
    }

    super::sqlx_runtime_outbox_adapter::outbox_emit_many_in_tx(&mut tx, &projection_events)
        .await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::normalize_applicant_profile;
    use seo_domain::applicability::{
        decide_support_resolution, ApplicabilityRuleCandidate, SupportResolutionDecision,
    };

    #[test]
    fn exact_selected_template_binding_is_pinned_not_the_current_catalog() {
        use contracts::generated::alegria::temporal::v1::{
            ContentBlockPlanItemState, ContentBlockPlanState, DraftAssembleOutputPayload,
            DraftState, EditorialBrief, SectionTemplateBinding,
        };
        let mut output = DraftAssembleOutputPayload {
            draft: Some(DraftState {
                page_node_key: "page".into(),
                page_brief_key: "brief".into(),
                ..Default::default()
            }),
            editorial_brief: Some(EditorialBrief {
                page_node_key: "page".into(),
                page_brief_key: "brief".into(),
                section_templates: vec![
                    SectionTemplateBinding {
                        template_key: "guide".into(),
                        section_role: "overview".into(),
                        template_version: 3,
                        template_body: "exact selected text".into(),
                        ..Default::default()
                    },
                    SectionTemplateBinding {
                        template_key: "unused".into(),
                        section_role: "fees".into(),
                        template_version: 9,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            content_block_plan: Some(ContentBlockPlanState {
                page_node_key: "page".into(),
                page_brief_key: "brief".into(),
                items: vec![ContentBlockPlanItemState {
                    template_key: "guide".into(),
                    section_role: "overview".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let selected = super::assembled_section_template_bindings(&output).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0]["template_key"], "guide");
        assert_eq!(selected[0]["template_version"], 3);
        output.editorial_brief.as_mut().unwrap().section_templates[0].template_body =
            "changed text".into();
        let changed = super::assembled_section_template_bindings(&output).unwrap();
        assert_ne!(selected[0]["content_hash"], changed[0]["content_hash"]);
        output.content_block_plan.as_mut().unwrap().page_brief_key = "foreign".into();
        assert!(super::assembled_section_template_bindings(&output).is_err());
    }

    #[test]
    fn exact_support_payload_is_pinned_only_when_referenced_by_a_claim() {
        use contracts::generated::alegria::temporal::v1::{
            ClaimLedgerEntry, DraftAssembleOutputPayload, DraftState, EditorialBrief,
            SeoVerifiedFactSupportState,
        };
        let mut output = DraftAssembleOutputPayload {
            draft: Some(DraftState {
                page_node_key: "page".into(),
                page_brief_key: "brief".into(),
                truth_snapshot_ref: "snapshot".into(),
                claim_ledger: vec![ClaimLedgerEntry {
                    support_refs: vec!["rule".into()],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            editorial_brief: Some(EditorialBrief {
                page_node_key: "page".into(),
                page_brief_key: "brief".into(),
                truth_snapshot_ref: "snapshot".into(),
                verified_support: vec![
                    SeoVerifiedFactSupportState {
                        support_ref: "rule".into(),
                        fragment_text: "original evidence".into(),
                        source_url: "https://example.test/source".into(),
                        ..Default::default()
                    },
                    SeoVerifiedFactSupportState {
                        support_ref: "unused".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        let evidence = super::assembled_support_evidence(&output).unwrap();
        let input = contracts::generated::alegria::temporal::v1::DraftNormalizeInputPayload {
            verified_support: output.editorial_brief.as_ref().unwrap().verified_support.clone(),
            ..Default::default()
        };
        let normalized =
            contracts::generated::alegria::temporal::v1::DraftNormalizeOutputPayload {
                draft: output.draft.clone(),
                ..Default::default()
            };
        let adapted = super::normalized_assembly_for_persistence(&input, &normalized);
        assert_eq!(super::assembled_support_evidence(&adapted).unwrap(), evidence);
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0]["support_ref"], "rule");
        assert_eq!(evidence[0]["support"]["fragment_text"], "original evidence");
        output.editorial_brief.as_mut().unwrap().verified_support[0].fragment_text =
            "replacement evidence".into();
        let changed = super::assembled_support_evidence(&output).unwrap();
        assert_ne!(evidence[0]["content_hash"], changed[0]["content_hash"]);
        let brief = output.editorial_brief.as_mut().unwrap();
        let mut conflict = brief.verified_support[0].clone();
        conflict.fragment_text = "conflicting evidence".into();
        brief.verified_support.push(conflict);
        assert!(super::assembled_support_evidence(&output).is_err());
    }

    fn candidate() -> ApplicabilityRuleCandidate {
        ApplicabilityRuleCandidate {
            rule_instance_id: "rule:1".to_string(),
            has_profile_overrides: false,
            has_apply_profile: false,
            has_conditional_profile: false,
            has_exclude_profile: false,
            has_waive_exception: false,
            has_remove_exception: false,
            has_replace_exception: false,
            has_add_requirement_exception: false,
            has_unresolved_exception_conditions: false,
        }
    }

    #[test]
    fn supports_apply_without_profile_overrides() {
        let decision = decide_support_resolution(&candidate());
        assert_eq!(decision, SupportResolutionDecision::Include);
    }

    #[test]
    fn excludes_conditional_without_context() {
        let mut flags = candidate();
        flags.has_profile_overrides = true;
        flags.has_conditional_profile = true;
        let decision = decide_support_resolution(&flags);
        assert_eq!(
            decision,
            SupportResolutionDecision::Unresolved("unresolved_conditional_applicability")
        );
    }

    #[test]
    fn excludes_replace_value_override_from_auto_support() {
        let mut flags = candidate();
        flags.has_replace_exception = true;
        let decision = decide_support_resolution(&flags);
        assert_eq!(
            decision,
            SupportResolutionDecision::Unresolved("unresolved_exception_override")
        );
    }

    #[test]
    fn excludes_profile_mismatch() {
        let mut flags = candidate();
        flags.has_profile_overrides = true;
        let decision = decide_support_resolution(&flags);
        assert_eq!(
            decision,
            SupportResolutionDecision::Excluded("profile_not_applicable")
        );
    }

    #[test]
    fn normalizes_known_profiles_only() {
        assert_eq!(normalize_applicant_profile("Minor").unwrap(), "minor");
        assert!(normalize_applicant_profile("base").is_err());
    }
}

async fn set_page_lifecycle_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_node_key: &str,
    to_state: &str,
    reason: &str,
) -> Result<(), DomainError> {
    let from_state: Option<String> = sqlx::query_scalar(
        "SELECT lifecycle_state FROM site.page_nodes WHERE page_node_key = $1 FOR UPDATE",
    )
    .bind(page_node_key)
    .fetch_optional(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    let Some(from_state) = from_state else {
        return Ok(());
    };

    // Generating or rechecking a new draft must never unpublish the live page.
    // Explicit rebuild transitions remain free to mark it as needs_rebuild.
    if from_state == to_state
        || (from_state == "published" && matches!(reason, "draft_assembled" | "draft_qa"))
    {
        return Ok(());
    }

    sqlx::query(
        "UPDATE site.page_nodes SET lifecycle_state = $1, updated_at = now() WHERE page_node_key = $2",
    )
    .bind(to_state)
    .bind(page_node_key)
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    sqlx::query(
        r#"
        INSERT INTO site.page_lifecycle_events
            (page_node_key, from_state, to_state, reason, actor, event_payload)
        VALUES ($1, $2, $3, $4, 'seo_system', $5)
        "#,
    )
    .bind(page_node_key)
    .bind(&from_state)
    .bind(to_state)
    .bind(reason)
    .bind(Json(json!({ "source": "temporal_activity" })))
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    Ok(())
}
