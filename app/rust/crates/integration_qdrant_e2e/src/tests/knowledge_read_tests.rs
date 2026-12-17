// The real SQLx adapter is the only evidence source. Neither Qdrant nor
// Neo4j is connected: retrieval projections cannot supply verified rules.

/// A13: the real editorial source-context port reads disposable Qdrant through
/// Voyage's stubbed HTTP boundary, but never treats a vector hit as PG Truth.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn knowledge_a13_editorial_source_context_uses_real_qdrant_and_typed_port() {
    use contracts::generated::alegria::sync::v1::QdrantUpsertCommand;
    use projection_delivery::projection_materialize_adapter;
    use prost::Message;
    use seo_application::knowledge::retrieve_source_context;
    use seo_ports::knowledge::{SourceContextCollection, SourceContextQuery};

    let pg = PostgresHarness::start().await.unwrap();
    let qdrant = QdrantHarness::start().await.unwrap();
    let voyage = stub_servers::spawn_voyage_contract_stub().await.unwrap();
    let _env = env_overrides::EnvOverrideGuard::apply([
        ("QDRANT_URL".to_string(), qdrant.qdrant_url.clone()),
        ("QDRANT_REST_URL".to_string(), qdrant.qdrant_rest_url.clone()),
        ("QDRANT_SKIP_COMPATIBILITY_CHECK".to_string(), "true".to_string()),
        ("VOYAGE_API_KEY".to_string(), "editorial-a13-stub".to_string()),
        ("VOYAGE_API_BASE_URL".to_string(), format!("{}/v1", voyage.base_url)),
        ("RETRIEVAL_CAPABILITY_REQUIRED".to_string(), "true".to_string()),
    ]);
    let reader = SqlxSeoRuntimeRepository::new(&pg.pool);
    let query = SourceContextQuery {
        run_id: Uuid::new_v4().to_string(),
        text: "Official visa requirements".into(),
        limit: 2,
    };
    let empty = retrieve_source_context(&reader, &query).await.unwrap();
    assert!(empty.is_empty(), "a successful empty Qdrant read must stay empty");

    // Insert through the production Outbox materialization effect. The search
    // result is non-authoritative even when its metadata claims source trust.
    let command = QdrantUpsertCommand {
        event_id: String::new(),
        collection_name: "raw_chunks_4".into(),
        entity_type: "raw_section".into(),
        entity_key: "a13:source-context".into(),
        point_id: Uuid::new_v4().to_string(),
        vector: vec![0.01; 1024],
        payload: None,
        distance: "cosine".into(),
        vector_size: 1024,
        metadata: std::collections::HashMap::from([
            ("retrieval_text".into(), "Official visa requirements".into()),
            ("source_url".into(), "https://example.gov/visa".into()),
            ("source_domain".into(), "example.gov".into()),
            ("section_type".into(), "requirements".into()),
            ("heading_path".into(), "Visa / requirements".into()),
        ]),
    };
    projection_materialize_adapter::dispatch_event(
        "qdrant",
        "QdrantUpsertCommand",
        &command.entity_key,
        "alegria.outbox.qdrant_upsert_command.v1",
        &command.encode_to_vec(),
    )
    .await
    .unwrap();

    let first = retrieve_source_context(&reader, &query).await.unwrap();
    let replay = retrieve_source_context(&reader, &query).await.unwrap();
    assert_eq!(first, replay);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].collection, SourceContextCollection::RawStandard);
    assert_eq!(first[0].chunk_key, "raw_chunks_4:a13:source-context");
    assert_eq!(first[0].source_domain, "example.gov");
    assert_eq!(first[0].content_md, "Official visa requirements");
    assert_eq!(first[0].collection.usage_policy(),
               "standard_source_neighborhood_not_fact_support");

    let verified: i64 = sqlx::query_scalar("SELECT count(*) FROM verified.rule_instances")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(verified, 0, "Qdrant evidence cannot create PostgreSQL verified Truth");
}
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn knowledge_a13_verified_context_reads_only_admissible_global_truth() {
    use primitives::errors::ErrorClass;
    use seo_application::knowledge::generate_verified_blocks;
    use seo_ports::{knowledge::VerifiedRulesQuery, VerifiedRulesReader};

    let pg = PostgresHarness::start().await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let context_key = format!("knowledge-a13-{suffix}");
    let run_id = Uuid::new_v4().to_string();
    let source_key = format!("https://knowledge-{suffix}.example.gov/fee");
    let country_code = format!("K{}", &suffix[..8]);

    sqlx::query(
        "INSERT INTO kb.visa_contexts (context_key,country_code,visa_family,citizenship_code) \
         VALUES ($1,$2,'tourist','BY')",
    )
    .bind(&context_key)
    .bind(&country_code)
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kb.sources (source_key,source_type,source_label,trust_level) \
         VALUES ($1,'government','Official source',5)",
    )
    .bind(&source_key)
    .execute(&pg.pool)
    .await
    .unwrap();

    for (idx, status, admissibility, amount) in [
        (1, "verified", "admissible", 35.0),
        (2, "verified", "not_admissible", 900.0),
        (3, "disputed", "admissible", 800.0),
        (4, "verified", "admissible", 700.0),
    ] {
        sqlx::query(
            "INSERT INTO verified.rule_instances \
             (rule_instance_id,context_key,rule_type_key,concept_key,role_type,params,status,source_key,publish_admissibility) \
             VALUES ($1,$2,'consular_fee','consular_fee','fee_item',$3,$4,$5,$6)",
        )
        .bind(format!("knowledge-{suffix}-{idx:02}"))
        .bind(&context_key)
        .bind(sqlx::types::Json(serde_json::json!({"amount": amount, "currency": "EUR"})))
        .bind(status)
        .bind(&source_key)
        .bind(admissibility)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO kb.applicant_profiles (profile_key,profile_type,label_ru) \
         VALUES ('knowledge-a13-student','status','Student') ON CONFLICT DO NOTHING",
    )
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO verified.rule_instance_profiles (rule_instance_id,profile_key) \
         VALUES ($1,'knowledge-a13-student')",
    )
    .bind(format!("knowledge-{suffix}-04"))
    .execute(&pg.pool)
    .await
    .unwrap();

    let query = VerifiedRulesQuery {
        run_id,
        context_key: context_key.clone(),
    };
    let reader = SqlxSeoRuntimeRepository::new(&pg.pool);
    let verified = reader.read_verified_rules(&query).await.unwrap().unwrap();
    assert_eq!(verified.context_key, context_key);
    assert_eq!(verified.rules.len(), 1, "pending, inadmissible or profile-bound rules must not leak");
    assert_eq!(verified.rules[0].role.as_str(), "fee_item");
    assert_eq!(verified.rules[0].source_key.as_deref(), Some(source_key.as_str()));
    assert_eq!(verified.rules[0].params.primary_value_text().as_deref(), Some("35"));

    let first = generate_verified_blocks(&reader, &query).await.unwrap();
    let replay = generate_verified_blocks(&reader, &query).await.unwrap();
    assert_eq!(first, replay, "read-only replay must be deterministic");
    assert!(first["fees_table"].contains("35"));
    for excluded in ["900", "800", "700"] {
        assert!(!first["fees_table"].contains(excluded));
    }

    // PostgreSQL can contain a verified/admissible JSON object without the
    // fields needed to render a numerical claim. It must not become 0 EUR or
    // a fabricated zero-day timeline, even though its status says verified.
    for (idx, role, params, missing_field) in [
        (5, "fee_item", serde_json::json!({"amount": 35.0}), "currency"),
        (6, "fee_item", serde_json::json!({"currency": "EUR"}), "amount"),
        (7, "timeline_item", serde_json::json!({}), "days"),
    ] {
        let rule_id = format!("knowledge-{suffix}-{idx:02}");
        sqlx::query(
            "INSERT INTO verified.rule_instances \
             (rule_instance_id,context_key,rule_type_key,concept_key,role_type,params,status,source_key,publish_admissibility) \
             VALUES ($1,$2,'consular_fee','consular_fee',$3,$4,'verified',$5,'admissible')",
        )
        .bind(&rule_id)
        .bind(&context_key)
        .bind(role)
        .bind(sqlx::types::Json(params))
        .bind(&source_key)
        .execute(&pg.pool)
        .await
        .unwrap();

        let invalid = reader.read_verified_rules(&query).await.unwrap_err();
        assert_eq!(invalid.class(), ErrorClass::ContractViolation);
        assert!(invalid.to_string().contains("stage=required_params"));
        assert!(invalid.to_string().contains(&query.run_id));
        assert!(invalid.to_string().contains(&rule_id));
        assert!(invalid.to_string().contains(missing_field));

        sqlx::query(
            "UPDATE verified.rule_instances SET publish_admissibility='not_admissible' \
             WHERE rule_instance_id=$1",
        )
        .bind(&rule_id)
        .execute(&pg.pool)
        .await
        .unwrap();
        assert_eq!(reader.read_verified_rules(&query).await.unwrap().unwrap().rules.len(), 1);
    }

    sqlx::query(
        "UPDATE verified.rule_instances SET publish_admissibility='not_admissible' \
         WHERE context_key=$1 AND rule_instance_id=$2",
    )
    .bind(&context_key)
    .bind(&verified.rules[0].rule_instance_id)
    .execute(&pg.pool)
    .await
    .unwrap();
    let no_truth = generate_verified_blocks(&reader, &query).await.unwrap_err();
    assert_eq!(no_truth.class(), ErrorClass::ValidationFailure);
    assert!(no_truth.to_string().contains("stage=verified_support"));

    sqlx::query("UPDATE kb.visa_contexts SET status='deprecated' WHERE context_key=$1")
        .bind(&context_key)
        .execute(&pg.pool)
        .await
        .unwrap();
    assert!(reader.read_verified_rules(&query).await.unwrap().is_none());
    let inactive = generate_verified_blocks(&reader, &query).await.unwrap_err();
    assert_eq!(inactive.class(), ErrorClass::ValidationFailure);
    assert!(inactive.to_string().contains("stage=active_context"));
}

/// Domain ownership changes cannot alter the registered Temporal JSON shape.
/// Keep this serialization assertion at the transport boundary, not in Domain.
#[test]
fn knowledge_canonical_mapping_temporal_wire_contract_is_stable() {
    use seo_domain::canonical_mapping::{execute, CanonicalMappingInput, MentionForMapping};

    let input = CanonicalMappingInput {
        section_id: "section-1".into(),
        mentions: vec![MentionForMapping {
            raw_text: "ПАСПОРТ".into(),
            entity_type: "concept".into(),
        }],
    };
    assert_eq!(
        serde_json::to_value(&input).unwrap(),
        serde_json::json!({
            "section_id": "section-1",
            "mentions": [{"raw_text": "ПАСПОРТ", "entity_type": "concept"}]
        })
    );
    let output = execute(&input);
    let json = serde_json::to_value(&output).unwrap();
    assert_eq!(json["mappings"][0]["matching_stage"], "normalized_alias");
    assert_eq!(json["mappings"][0]["canonical_key"], "passport");
    assert_eq!(json["mappings"][0]["needs_hitl"], false);
    assert_eq!(json["mappings"][0]["qdrant_score"], serde_json::Value::Null);
}

/// A13: exercise the exact production canonical-search adapter against real
/// Qdrant, with only the paid Voyage HTTP boundary replaced by a local stub.
/// A vector suggestion changes a mapping, never PostgreSQL verified Truth.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn knowledge_a13_canonical_vector_retrieval_uses_real_qdrant_and_hitl_gate() {
    use contracts::generated::alegria::sync::v1::QdrantUpsertCommand;
    use projection_delivery::projection_materialize_adapter;
    use runtime_composition::adapters::canonical_vector_search_adapter::CanonicalVectorSearchAdapter;
    use prost::Message;
    use seo_application::knowledge::resolve_canonical_vector_mappings;
    use seo_domain::canonical_mapping::{
        execute, CanonicalMappingInput, MatchingStage, MentionForMapping,
    };
    use seo_ports::{knowledge::CanonicalVectorLookup, CanonicalVectorSearchPort};

    let qdrant = QdrantHarness::start().await.unwrap();
    let voyage = stub_servers::spawn_voyage_contract_stub().await.unwrap();
    let _env = env_overrides::EnvOverrideGuard::apply([
        ("QDRANT_URL".to_string(), qdrant.qdrant_url.clone()),
        ("QDRANT_REST_URL".to_string(), qdrant.qdrant_rest_url.clone()),
        ("QDRANT_SKIP_COMPATIBILITY_CHECK".to_string(), "true".to_string()),
        ("VOYAGE_API_KEY".to_string(), "canonical-e2e-stub".to_string()),
        (
            "VOYAGE_API_BASE_URL".to_string(),
            format!("{}/v1", voyage.base_url),
        ),
        ("VOYAGE_CANONICAL_COLLECTION".to_string(), "kb_canonical_4".to_string()),
        ("CANONICAL_VECTOR_RETRIEVAL_REQUIRED".to_string(), "true".to_string()),
        ("VOYAGE_RERANK_REQUIRED".to_string(), "true".to_string()),
    ]);
    let adapter = CanonicalVectorSearchAdapter;
    let mapping_input = CanonicalMappingInput {
        section_id: "canonical-qdrant-e2e".into(),
        mentions: vec![MentionForMapping {
            raw_text: "Unseen consular concept".into(),
            entity_type: "concept".into(),
        }],
    };
    let symbolic = execute(&mapping_input).mappings;
    assert_eq!(symbolic[0].matching_stage, MatchingStage::VectorQdrant);

    // A valid, empty live collection cannot certify the symbolic candidate.
    assert_eq!(
        adapter
            .search_canonical_concepts(&mapping_input.mentions[0].raw_text)
            .await
            .unwrap(),
        CanonicalVectorLookup::Candidates(vec![])
    );
    let empty = resolve_canonical_vector_mappings(&adapter, symbolic.clone())
        .await
        .unwrap();
    assert!(empty[0].needs_hitl);
    assert!(empty[0].canonical_key.is_none());
    assert_eq!(empty[0].match_method, "qdrant_no_candidates");

    // Both hits pass through the same REST materialization used by the Outbox
    // worker. The deterministic Voyage query vector is positive; the second
    // Qdrant vector is opposite, so ranking remains unambiguous before rerank.
    for (concept_key, vector_value) in [
        ("canonical:official_concept", 0.01_f32),
        ("canonical:unrelated_concept", -0.01_f32),
    ] {
        let entity_key = format!("canonical-e2e:{concept_key}");
        let command = QdrantUpsertCommand {
            event_id: String::new(),
            collection_name: "kb_canonical_4".into(),
            entity_type: "canonical_concept".into(),
            entity_key: entity_key.clone(),
            point_id: Uuid::new_v4().to_string(),
            vector: vec![vector_value; 1024],
            payload: None,
            distance: "cosine".into(),
            vector_size: 1024,
            metadata: std::collections::HashMap::from([
                ("concept_key".into(), concept_key.into()),
                ("label_ru".into(), format!("Label for {concept_key}")),
            ]),
        };
        projection_materialize_adapter::dispatch_event(
            "qdrant",
            "QdrantUpsertCommand",
            &entity_key,
            "alegria.outbox.qdrant_upsert_command.v1",
            &command.encode_to_vec(),
        )
        .await
        .unwrap();
    }

    let candidates = adapter
        .search_canonical_concepts(&mapping_input.mentions[0].raw_text)
        .await
        .unwrap();
    let CanonicalVectorLookup::Candidates(candidates) = candidates else {
        panic!("required provider must produce a real Qdrant retrieval result");
    };
    assert_eq!(candidates.len(), 2, "both real Qdrant points must survive retrieval");
    assert_eq!(candidates[0].canonical_key.as_deref(), Some("canonical:official_concept"));
    assert_eq!(candidates[0].score, 1.0, "Voyage rerank must set the top score");
    assert_eq!(candidates[1].score, 0.5, "Voyage rerank must score the second hit");

    let resolved = resolve_canonical_vector_mappings(&adapter, symbolic)
        .await
        .unwrap();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].canonical_key.as_deref(), Some("canonical:official_concept"));
    assert_eq!(resolved[0].matching_stage, MatchingStage::VectorQdrant);
    assert_eq!(resolved[0].mapping_type, "auto_map");
    assert!(!resolved[0].needs_hitl);
    assert_eq!(resolved[0].match_method, "qdrant_retrieval");

    // The same real Qdrant and Voyage endpoints also serve the typed
    // read-only neighborhood contract used by Truth diagnostics.
    use runtime_composition::adapters::semantic_neighbor_search_adapter::SemanticNeighborSearchAdapter;
    use seo_application::knowledge::retrieve_semantic_neighbors;
    use seo_ports::knowledge::{SemanticNeighborCollection, SemanticNeighborQuery};

    let neighborhood = retrieve_semantic_neighbors(
        &SemanticNeighborSearchAdapter,
        &SemanticNeighborQuery {
            text: mapping_input.mentions[0].raw_text.clone(),
            primary: SemanticNeighborCollection::CanonicalConcepts,
            fallback: None,
            limit: 5,
            retrieval_required: true,
            contextual_required: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(neighborhood.collection_used.as_deref(), Some("kb_canonical_4"));
    assert_eq!(neighborhood.neighbors.len(), 2);
    assert_eq!(neighborhood.neighbors[0].score, 1.0);
    assert_eq!(neighborhood.reason_codes, vec!["semantic_neighbors_reranked"]);

    let empty_fallback = retrieve_semantic_neighbors(
        &SemanticNeighborSearchAdapter,
        &SemanticNeighborQuery {
            text: mapping_input.mentions[0].raw_text.clone(),
            primary: SemanticNeighborCollection::RawContextual,
            fallback: Some(SemanticNeighborCollection::RawStandard),
            limit: 4,
            retrieval_required: true,
            contextual_required: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(empty_fallback.collection_used.as_deref(), Some("raw_chunks_4"));
    assert!(empty_fallback.neighbors.is_empty());
    assert_eq!(
        empty_fallback.reason_codes,
        vec!["raw_chunks_ctx:empty", "semantic_neighbors_empty"]
    );
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn knowledge_a13_source_vector_exact_grpc_readback() {
    // Keep the large gRPC scenario off the default test thread stack.
    Box::pin(verify_source_vector_readback()).await;
}

#[cfg(feature = "e2e")]
async fn verify_source_vector_readback() {
    use vector_qdrant::{
        connect_qdrant, ensure_default_dense_collection, ensure_dense_collection,
        mark_source_points_indexed, read_exact_dense_vectors, read_indexable_dense_vectors,
        search_dense_grouped, upsert_embedding_points, verify_dense_collection,
        verify_dense_embedding_points,
        DenseEmbeddingPoint, Distance,
    };
    let qdrant = QdrantHarness::start().await.unwrap();
    let client = connect_qdrant(&qdrant.qdrant_url).await.unwrap();
    let collection = "source_vectors_exact_readback";
    ensure_default_dense_collection(&client, collection, 2).await.unwrap();
    let expected = vec![DenseEmbeddingPoint {
        point_id: Uuid::new_v4().to_string(),
        vector: vec![3.0, 4.0],
        payload: std::collections::BTreeMap::from([
            ("source_key".into(), "https://example.test/one".into()),
            ("snapshot_ref".into(), "revision-one".into()),
            ("section_id".into(), "1".into()),
        ]),
    }];
    assert!(!verify_dense_embedding_points(&client, collection, &expected).await.unwrap());
    upsert_embedding_points(&client, collection, expected.clone()).await.unwrap();
    assert!(verify_dense_embedding_points(&client, collection, &expected).await.unwrap());
    let mut wrong = expected.clone();
    wrong[0].payload.insert("snapshot_ref".into(), "revision-two".into());
    assert!(!verify_dense_embedding_points(&client, collection, &wrong).await.unwrap());
    wrong = expected.clone();
    wrong[0].vector = vec![4.0, 3.0];
    assert!(!verify_dense_embedding_points(&client, collection, &wrong).await.unwrap());
    upsert_embedding_points(&client, collection, expected.clone()).await.unwrap();
    assert!(verify_dense_embedding_points(&client, collection, &expected).await.unwrap());
    // The paid artifact uses Dot to retain exact coordinates, not a cosine
    // transform. A missing/foreign point is a typed read error, never a miss
    // that can authorize another paid request.
    let paid="paid_vectors_exact_readback";
    ensure_dense_collection(&client, paid, 2, Distance::Dot).await.unwrap();
    assert!(verify_dense_collection(&client,paid,2,Distance::Dot).await.is_ok());
    assert!(verify_dense_collection(&client,paid,3,Distance::Dot).await.is_err());
    assert!(verify_dense_collection(&client,paid,2,Distance::Cosine).await.is_err());
    let descriptors:Vec<_>=expected.iter().map(|point|
        (point.point_id.clone(),point.payload.clone())).collect();
    assert!(read_exact_dense_vectors(&client,paid,&descriptors).await.is_err());
    upsert_embedding_points(&client,paid,expected.clone()).await.unwrap();
    assert_eq!(read_exact_dense_vectors(&client,paid,&descriptors).await.unwrap(),
        vec![vec![3.0,4.0]]);
    let mut wrong=descriptors.clone();
    wrong[0].1.insert("snapshot_ref".into(),"foreign".into());
    assert!(read_exact_dense_vectors(&client,paid,&wrong).await.is_err());
    vector_qdrant::delete_point_ids(&client,paid,vec![expected[0].point_id.clone()]).await.unwrap();
    assert!(read_exact_dense_vectors(&client,paid,&descriptors).await.is_err());
    // Reuse the same collection and points for indexed retrieval. Two
    // overlapping paid artifacts may share a source identity but produce
    // only one hit in a grouped search. Index activation changes no vector.
    let mut points=expected.clone();
    points[0].vector=vec![0.6,0.8];
    points[0].payload.insert("item_key".into(),"same-source".into());
    let mut overlap=points[0].clone();
    overlap.point_id=Uuid::new_v4().to_string();
    points.push(overlap);
    let descriptors:Vec<_>=points.iter().map(|p|(p.point_id.clone(),p.payload.clone())).collect();
    let ids:Vec<_>=points.iter().map(|p|p.point_id.clone()).collect();
    upsert_embedding_points(&client,paid,points).await.unwrap();
    let filter=vector_qdrant::Filter::must([vector_qdrant::Condition::matches("source_indexed","true".to_string())]);
    assert!(search_dense_grouped(&client,paid,vec![0.6,0.8],10,"item_key",filter.clone()).await.unwrap().is_empty());
    assert!(read_indexable_dense_vectors(&client,paid,&descriptors,true).await.is_err());
    let original=read_indexable_dense_vectors(&client,paid,&descriptors,false).await.unwrap();
    mark_source_points_indexed(&client,paid,&ids).await.unwrap();
    assert_eq!(read_indexable_dense_vectors(&client,paid,&descriptors,true).await.unwrap(),original);
    assert_eq!(search_dense_grouped(&client,paid,vec![0.6,0.8],10,"item_key",filter).await.unwrap().len(),1);

    // Exercise the actual Stage 3 adapters against the real Qdrant server.
    // Synthetic unit vectors isolate storage and provenance from paid HTTP.
    use knowledge_vector_core::embedding_storage::{
        prepare_embedding_storage,persist_embedding_result,read_embedding_reference,
        persist_addressed_embedding_result,publish_source_texts,
    };
    use knowledge_vector_core::source_retrieval::{index_source_vectors,search_source_vectors};
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::operations::FactSourceV1;
    use truth_domain::vector_embedding_contract::{
        EmbeddingRequestV1,EmbeddingProfileV1,EmbeddingModelV1,EmbeddingModeV1,
        EmbeddingDimensionV1,EmbeddingCorpusV1,EmbeddingTextV1,EmbeddingSetV1,
        EmbeddedItemV1,EmbeddingReferenceV1,embedding_result_point_id,
    };
    use truth_domain::vector_sources::{source_vector_collection,SourceVectorSearchV1,SourceVectorSearchPolicyV1,SourceVectorSearchModeV1,SourceVectorScoreKindV1};
    let scope=KnowledgeScopeV1 {
        tenant_id:"tenant".into(),site_key:"catalog".into(),topic_key:"furniture".into(),
    };
    let source=FactSourceV1 {
        source_key:"https://example.test/manual".into(),snapshot_ref:"rev-1".into(),section_id:"1".into(),
    };
    let request=EmbeddingRequestV1 {
        scope:scope.clone(),
        profile:EmbeddingProfileV1 {model:EmbeddingModelV1::Voyage4,
            dimension:EmbeddingDimensionV1::D256,mode:EmbeddingModeV1::Document},
        corpus:EmbeddingCorpusV1::Text {items:vec![EmbeddingTextV1 {
            key:"fragment".into(),text:"Solid oak table".into(),source:Some(source.clone()),
        }]},
    };
    let mut unit=vec![0.0;256];unit[0]=1.0;
    let set=EmbeddingSetV1 {
        scope:scope.clone(),profile:request.profile,
        items:vec![EmbeddedItemV1 {
            identity:request.identities("tenant").unwrap().remove(0),vector:unit.clone(),
        }],
    };
    let origin="a".repeat(64);
    let request_bytes=serde_json::to_vec(&request).unwrap();
    let reference=EmbeddingReferenceV1::from_result(&request_bytes,&set,&origin,"tenant").unwrap();
    prepare_embedding_storage(&client,&request).await.unwrap();
    assert!(read_embedding_reference(&client,&reference,"tenant").await.is_err());
    let saved=persist_embedding_result(&client,&request,&set,&origin,"tenant").await.unwrap();
    assert_eq!(saved,set);
    assert_eq!(read_embedding_reference(&client,&reference,"tenant").await.unwrap(),set);
    // Real Qdrant readback participates in the same reuse algorithm used for
    // paid inputs. The logical result keeps NEW source lineage; no second
    // vector is persisted and no Voyage transport is involved in this proof.
    use knowledge_vector_core::embedding_reuse::{assemble_reuse,resolve_reuse,result_addresses};
    let mut next_request=request.clone();
    let EmbeddingCorpusV1::Text {items}=&mut next_request.corpus else {unreachable!()};
    let mut next_source=source.clone();
    next_source.snapshot_ref="rev-2".into();
    items[0].key="current-fragment".into();
    items[0].source=Some(next_source.clone());
    items.push(EmbeddingTextV1 {
        key:"new-fragment".into(),text:"Beech chair".into(),source:None,
    });
    let candidates=std::slice::from_ref(&reference);
    let (plan,reused)=resolve_reuse(&client,&next_request,candidates,"tenant").await.unwrap();
    assert_eq!(reused.len(),1);
    assert_eq!(plan.slots[0].as_ref().unwrap().ordinal,0);
    assert!(plan.slots[1].is_none());
    let missing=plan.missing_request.clone().unwrap();
    let mut fresh_vector=vec![0.0;256];fresh_vector[1]=1.0;
    let fresh=EmbeddingSetV1 {
        scope:missing.scope.clone(),profile:missing.profile,
        items:vec![EmbeddedItemV1 {
            identity:missing.identities("tenant").unwrap().remove(0),vector:fresh_vector,
        }],
    };
    let mixed=assemble_reuse(&next_request,&reused,Some(&fresh),"tenant").unwrap();
    assert_eq!(mixed.items[0].identity.source.as_ref(),Some(&next_source));
    assert_eq!(mixed.items[0].identity.key,"current-fragment");
    assert_eq!(mixed.items[0].vector,set.items[0].vector);
    assert_eq!(mixed.items[1].vector,fresh.items[0].vector);
    let mixed_origin="f".repeat(64);
    let points=result_addresses(&next_request,&plan,&mixed_origin,"tenant").unwrap();
    // A changed source section needs its own searchable projection.
    assert_eq!(points[0].origin,mixed_origin);
    let mixed_reference=EmbeddingReferenceV1::from_addressed_result(
        &serde_json::to_vec(&next_request).unwrap(),&mixed,&mixed_origin,points,"tenant").unwrap();
    assert_eq!(persist_addressed_embedding_result(&client,&next_request,&mixed,&mixed_reference,"tenant")
        .await.unwrap(),mixed);
    // Reordering/renaming an unchanged source does not write another point.
    let mut renamed=request.clone();
    let EmbeddingCorpusV1::Text {items}=&mut renamed.corpus else {unreachable!()};
    items[0].key="renamed-only".into();
    let (plan,reused)=resolve_reuse(&client,&renamed,candidates,"tenant").await.unwrap();
    let renamed_result=assemble_reuse(&renamed,&reused,None,"tenant").unwrap();
    let renamed_origin="9".repeat(64);
    let points=result_addresses(&renamed,&plan,&renamed_origin,"tenant").unwrap();
    assert_eq!(points,reference.points);
    let renamed_ref=EmbeddingReferenceV1::from_addressed_result(
        &serde_json::to_vec(&renamed).unwrap(),&renamed_result,&renamed_origin,points,"tenant").unwrap();
    assert_eq!(persist_addressed_embedding_result(&client,&renamed,&renamed_result,&renamed_ref,"tenant")
        .await.unwrap(),renamed_result);
    assert_eq!(read_embedding_reference(&client,&reference,"tenant").await.unwrap(),set);
    let mut only_saved=next_request.clone();
    let EmbeddingCorpusV1::Text {items}=&mut only_saved.corpus else {unreachable!()};
    items.pop();
    let (plan,all_reused)=resolve_reuse(&client,&only_saved,candidates,"tenant").await.unwrap();
    assert!(plan.missing_request.is_none());
    assert_eq!(assemble_reuse(&only_saved,&all_reused,None,"tenant").unwrap().items[0].vector,
        set.items[0].vector);
    let mut damaged=reference.clone();damaged.result_sha256="e".repeat(64);
    assert!(resolve_reuse(&client,&next_request,&[damaged],"tenant").await.is_err());
    let mut query_request=request.clone();
    query_request.profile.mode=EmbeddingModeV1::Query;
    query_request.corpus=EmbeddingCorpusV1::Text {items:vec![EmbeddingTextV1 {
        key:"query".into(),text:"oak table".into(),source:None,
    }]};
    let query=EmbeddingSetV1 {
        scope:scope.clone(),profile:query_request.profile,
        items:vec![EmbeddedItemV1 {
            identity:query_request.identities("tenant").unwrap().remove(0),vector:unit,
        }],
    };
    let query_origin="b".repeat(64);
    let query_reference=EmbeddingReferenceV1::from_result(
        &serde_json::to_vec(&query_request).unwrap(),&query,&query_origin,"tenant").unwrap();
    persist_embedding_result(&client,&query_request,&query,&query_origin,"tenant").await.unwrap();
    {
        use truth_domain::scoped_vector_candidates::{entity_dictionary_collection, EntityVectorQueryV2};
        use knowledge_vector_core::entity_retrieval::search_dictionary;

        let dictionary = entity_dictionary_collection(request.profile);
        let scoped = EntityVectorQueryV2 {
            query: query_reference.clone(),
            dictionary_revision: "r2".into(),
            limit: 2,
        };
        assert!(search_dictionary(&client, &scoped, "foreign").await.is_err());
        assert!(search_dictionary(&client, &scoped, "tenant").await.is_err());
        vector_qdrant::ensure_dense_collection(&client, &dictionary, 256, vector_qdrant::Distance::Cosine).await.unwrap();
        assert!(search_dictionary(&client, &scoped, "tenant").await.is_err());
        // Install the dictionary-only indexes and verify every indexed predicate.
        vector_qdrant::prepare_keyword_indexes(&client, &dictionary, ["canonical_key", "status", "dictionary_revision", "tenant_id", "site_key", "topic_key", "model", "dimension", "mode"]).await.unwrap();
        let point = |key: &str, site: &str, revision: &str, status: &str| {
            let mut vector = vec![0.0; 256];
            vector[0] = 1.0;
            vector_qdrant::DenseEmbeddingPoint {
                point_id: Uuid::new_v4().to_string(),
                vector,
                payload: [
                    ("tenant_id", "tenant"), ("site_key", site), ("topic_key", "furniture"),
                    ("canonical_key", key), ("dictionary_revision", revision), ("status", status),
                    ("model", "voyage-4"), ("dimension", "256"), ("mode", "document"),
                ].into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
            }
        };
        vector_qdrant::upsert_embedding_points(&client, &dictionary, vec![
            point("allowed", "catalog", "r2", "active"),
            point("allowed", "catalog", "r2", "active"),
            point("obsolete", "catalog", "r1", "active"),
            point("withdrawn", "catalog", "r2", "withdrawn"),
            point("foreign-site", "elsewhere", "r2", "active"),
        ]).await.unwrap();
        let result = search_dictionary(&client, &scoped, "tenant").await.unwrap();
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].canonical_key, "allowed");
        assert_eq!(result.scope, scoped.query.scope);
        assert_eq!(result.dictionary_revision, "r2");
        assert!(!result.filled_limit);
        let mut prior = scoped;
        prior.dictionary_revision = "r1".into();
        assert_eq!(search_dictionary(&client, &prior, "tenant").await.unwrap().hits[0].canonical_key, "obsolete");
        eprintln!("CI_STAGE3_ENTITY_V2=PASS missing_index denied duplicate site status and revision prefilter");
    }
    let search=SourceVectorSearchV1 {
        query:read_embedding_reference(&client,&query_reference,"tenant").await.unwrap(),
        policy:SourceVectorSearchPolicyV1 {limit:10,mode:SourceVectorSearchModeV1::Semantic,freshness:truth_domain::vector_sources::SourceSearchFreshnessV1::CurrentLatest,exclude:vec![],inspect:vec![]},
    };
    let collection=source_vector_collection(request.profile);
    use knowledge_vector_core::source_retrieval::AdmittedSourceSections;
    let revisions=[AdmittedSourceSections {section_ids:vec!["1".into(),"2".into(),"3".into()],source_key:source.source_key.clone(),snapshot_ref:source.snapshot_ref.clone()}];
    let crossed=[
        AdmittedSourceSections {section_ids:vec!["99".into()],..revisions[0].clone()},
        AdmittedSourceSections {snapshot_ref:"rev-2".into(),..revisions[0].clone()},
        AdmittedSourceSections {source_key:"https://other.example.test".into(),..revisions[0].clone()},
    ];
    let before=Box::pin(search_source_vectors(&client,&collection,&search,&revisions,"tenant")).await.unwrap();
    assert!(before.hits.is_empty());
    assert_eq!(before.index_observation.unwrap().active_points,0);
    let mut inspect=search.clone();
    use truth_domain::vector_sources::ExpectedSourceSectionV1;
    inspect.policy.inspect=vec![
        ExpectedSourceSectionV1 {source:source.clone(),text_hash:set.items[0].identity.text_hash.clone()},
        ExpectedSourceSectionV1 {source:truth_domain::operations::FactSourceV1 {section_id:"missing".into(),..source.clone()},text_hash:set.items[0].identity.text_hash.clone()},
        ExpectedSourceSectionV1 {source:next_source.clone(),text_hash:set.items[0].identity.text_hash.clone()},
    ];
    let before=Box::pin(search_source_vectors(&client,&collection,&inspect,&revisions,"tenant")).await.unwrap().index_observation.unwrap();
    assert_eq!(before.sections[0].active_points,0);
    assert_eq!(before.sections[0].inactive_points,1);
    assert_eq!(before.sections[1].active_points+before.sections[1].inactive_points,0);
    assert_eq!(before.sections[2].active_points,0);
    assert_eq!(before.sections[2].inactive_points,1);
    assert!(index_source_vectors(&client,&reference,"tenant").await.is_err());
    publish_source_texts(&client,&request,&reference,"tenant").await.unwrap();
    assert_eq!(read_embedding_reference(&client,&reference,"tenant").await.unwrap(),set);
    let receipt=index_source_vectors(&client,&reference,"tenant").await.unwrap();
    assert_eq!(receipt.point_ids,vec![embedding_result_point_id(&origin,0).unwrap()]);
    assert_eq!(index_source_vectors(&client,&reference,"tenant").await.unwrap(),receipt);
    assert_eq!(read_embedding_reference(&client,&reference,"tenant").await.unwrap(),set);
    assert!(Box::pin(search_source_vectors(&client,&collection,&search,&crossed,"tenant")).await.unwrap().hits.is_empty());
    assert!(Box::pin(search_source_vectors(&client,&collection,&search,&[],"tenant")).await.unwrap().hits.is_empty());
    let found=Box::pin(search_source_vectors(&client,&collection,&search,&revisions,"tenant")).await.unwrap();
    assert_eq!(found.hits.len(),1);
    assert_eq!(found.hits[0].identity.source.as_ref(),Some(&source));
    assert_eq!(found.hits[0].score,1.0);
    assert_eq!(found.score_kind,SourceVectorScoreKindV1::DenseDot);
    found.validate("tenant").unwrap();
    assert!(found.index_observation.is_none());
    let after=Box::pin(search_source_vectors(&client,&collection,&inspect,&revisions,"tenant")).await.unwrap().index_observation.unwrap();
    assert_eq!(after.active_points,1);
    assert_eq!(after.sections[0].active_points,1);
    assert_eq!(after.sections[0].inactive_points,0);
    assert_eq!(after.sections[1].active_points+after.sections[1].inactive_points,0);
    assert_eq!(after.sections[2].active_points,0);
    assert_eq!(after.sections[2].inactive_points,1);
    let mut foreign=inspect.clone();foreign.query.scope.topic_key="foreign".into();
    let foreign=Box::pin(search_source_vectors(&client,&collection,&foreign,&revisions,"tenant")).await.unwrap().index_observation.unwrap();
    assert_eq!(foreign.active_points,0);
    assert!(foreign.sections.iter().all(|s|s.active_points==0 && s.inactive_points==0));
    eprintln!("CI_SOURCE_INDEX_OBSERVATION=PASS missing inactive active foreign_scope");
    use truth_domain::vector_sources::SourceTextSelectionV1;
    let mut lexical=truth_domain::vector_sources::SourceTextSearchV1 {
        scope:scope.clone(),profile:request.profile,selection:SourceTextSelectionV1::Lexical {text:"oak".into(),limit:10,exclude:vec![]},
        freshness:truth_domain::vector_sources::SourceSearchFreshnessV1::CurrentLatest,inspect:vec![],
    };
    assert!(Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&crossed,"tenant")).await.unwrap().hits.is_empty());
    assert!(Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&[],"tenant")).await.unwrap().hits.is_empty());
    let lexical_found=Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&revisions,"tenant")).await.unwrap();
    assert_eq!(lexical_found.score_kind,SourceVectorScoreKindV1::LexicalBm25);
    lexical_found.validate("tenant").unwrap();
    assert_eq!(lexical_found.query_hash,lexical.query_hash());
    assert_eq!(lexical_found.hits.len(),1);
    assert_eq!(lexical_found.hits[0].identity.source.as_ref(),Some(&source));
    assert!(Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&revisions,"foreign")).await.is_err());
    lexical.inspect=inspect.policy.inspect.clone();
    lexical.selection=SourceTextSelectionV1::Lexical {text:"absentterm".into(),limit:10,exclude:vec![]};
    let empty=Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&revisions,"tenant")).await.unwrap();
    assert!(empty.hits.is_empty());
    assert_eq!(empty.index_observation.unwrap().sections,after.sections);
    lexical.selection=SourceTextSelectionV1::InspectIndex;
    let report=Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical,&revisions,"tenant")).await.unwrap();
    assert_eq!(report.score_kind,SourceVectorScoreKindV1::IndexInspection);
    assert_eq!(report.limit,0);
    assert!(report.hits.is_empty());
    assert_eq!(report.index_observation.unwrap().sections,after.sections);
    let mut absent=lexical.clone();absent.profile.dimension=EmbeddingDimensionV1::D2048;
    let absent_collection=source_vector_collection(absent.profile);
    assert!(!client.collection_exists(&absent_collection).await.unwrap());
    let absent_result=Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&absent,&revisions,"tenant")).await.unwrap();
    let observation=absent_result.index_observation.unwrap();
    assert!(!observation.collection_present);
    assert_eq!(observation.active_points,0);
    assert!(observation.sections.iter().all(|s|s.active_points==0 && s.inactive_points==0));
    assert!(!client.collection_exists(&absent_collection).await.unwrap());
    eprintln!("CI_SOURCE_INDEX_INSPECT_ONLY=PASS no_query no_collection_creation absent_collection");
    lexical.profile.mode=EmbeddingModeV1::Query;
    assert!(lexical.validate("tenant").is_err());
    let mut hybrid=search.clone();
    hybrid.policy.mode=SourceVectorSearchModeV1::Hybrid {text:"oak table".into(),prefetch:20};
    hybrid.policy.inspect=inspect.policy.inspect.clone();
    assert!(Box::pin(search_source_vectors(&client,&collection,&hybrid,&crossed,"tenant")).await.unwrap().hits.is_empty());
    assert!(Box::pin(search_source_vectors(&client,&collection,&hybrid,&[],"tenant")).await.unwrap().hits.is_empty());
    let hybrid_found=Box::pin(search_source_vectors(&client,&collection,&hybrid,&revisions,"tenant")).await.unwrap();
    assert_eq!(hybrid_found.score_kind,SourceVectorScoreKindV1::ReciprocalRankFusion);
    hybrid_found.validate("tenant").unwrap();
    assert_eq!(hybrid_found.index_observation.as_ref().unwrap().sections,after.sections);
    assert_eq!(hybrid_found.hits.len(),1);
    assert_eq!(hybrid_found.hits[0].identity.source.as_ref(),Some(&source));
    hybrid.policy.mode=SourceVectorSearchModeV1::Hybrid {text:"different query".into(),prefetch:20};
    assert!(Box::pin(search_source_vectors(&client,&collection,&hybrid,&revisions,"tenant")).await.is_err());
    // Native Discovery reuses exact stored query and source vectors.
    // The selected examples must not be returned as discoveries.
    use truth_domain::vector_sources::{SourceDiscoveryV1,DiscoveryPairV1,DiscoveryExampleV1,SourceSearchFreshnessV1};
    let mut negative_source=source.clone();negative_source.section_id="2".into();
    let mut candidate_source=source.clone();candidate_source.section_id="3".into();
    let other_request=EmbeddingRequestV1 {
        scope:scope.clone(),profile:request.profile,
        corpus:EmbeddingCorpusV1::Text {items:vec![
            EmbeddingTextV1 {key:"negative".into(),text:"metal machinery".into(),source:Some(negative_source.clone())},
            EmbeddingTextV1 {key:"candidate".into(),text:"wooden dining table".into(),source:Some(candidate_source.clone())},
        ]},
    };
    let mut opposite=vec![0.0;256];opposite[1]=1.0;
    let mut similar=vec![0.0;256];similar[0]=0.8;similar[1]=0.6;
    let other_set=EmbeddingSetV1 {
        scope:scope.clone(),profile:request.profile,
        items:other_request.identities("tenant").unwrap().into_iter()
            .zip([opposite,similar]).map(|(identity,vector)|EmbeddedItemV1 {identity,vector}).collect(),
    };
    let other_origin="8".repeat(64);
    let other_ref=EmbeddingReferenceV1::from_result(&serde_json::to_vec(&other_request).unwrap(),
        &other_set,&other_origin,"tenant").unwrap();
    persist_embedding_result(&client,&other_request,&other_set,&other_origin,"tenant").await.unwrap();
    publish_source_texts(&client,&other_request,&other_ref,"tenant").await.unwrap();
    let other_index=index_source_vectors(&client,&other_ref,"tenant").await.unwrap();
    // Continue a bounded search after reviewing the first hit. Exclusion is
    // inside native retrieval, never an after-the-fact truncation.
    let mut next=search.clone();next.policy.limit=1;
    let first=Box::pin(search_source_vectors(&client,&collection,&next,&revisions,"tenant")).await.unwrap();
    assert_eq!(first.hits[0].identity.source.as_ref(),Some(&source));
    next.policy.exclude=vec![first.hits[0].identity.key.clone()];
    let second=Box::pin(search_source_vectors(&client,&collection,&next,&revisions,"tenant")).await.unwrap();
    assert_eq!(second.hits[0].identity.source.as_ref(),Some(&candidate_source));
    next.policy.mode=SourceVectorSearchModeV1::Hybrid {text:"oak table".into(),prefetch:20};
    let second=Box::pin(search_source_vectors(&client,&collection,&next,&revisions,"tenant")).await.unwrap();
    assert_eq!(second.hits.len(),1);
    assert!(!next.policy.exclude.contains(&second.hits[0].identity.key));
    let lexical_next=truth_domain::vector_sources::SourceTextSearchV1 {
        scope:scope.clone(),profile:request.profile,selection:SourceTextSelectionV1::Lexical {text:"table".into(),limit:10,exclude:next.policy.exclude.clone()},
        freshness:SourceSearchFreshnessV1::CurrentLatest,inspect:vec![],
    };
    let second=Box::pin(knowledge_vector_core::source_retrieval::search_source_text(&client,&lexical_next,&revisions,"tenant")).await.unwrap();
    assert_eq!(second.hits.len(),1);
    assert_eq!(second.hits[0].identity.source.as_ref(),Some(&candidate_source));
    let discovery=SourceDiscoveryV1 {
        target:query_reference.clone(),examples:vec![reference.clone(),other_ref],
        pairs:vec![DiscoveryPairV1 {
            positive:DiscoveryExampleV1 {reference_index:0,key:"fragment".into()},
            negative:DiscoveryExampleV1 {reference_index:1,key:"negative".into()},
        }],limit:10,freshness:SourceSearchFreshnessV1::CurrentLatest,exclude:vec![],inspect:vec![],
    };
    let discovered=knowledge_vector_core::source_retrieval::discover_source_vectors(&client,&discovery,"tenant").await.unwrap();
    assert_eq!(discovered.score_kind,SourceVectorScoreKindV1::Discovery);
    assert_eq!(discovered.query_hash,discovery.query_hash().unwrap());
    assert_eq!(discovered.hits.len(),1);
    assert_eq!(discovered.hits[0].identity.source.as_ref(),Some(&candidate_source));
    discovered.validate("tenant").unwrap();
    let mut next=discovery.clone();next.exclude=vec![discovered.hits[0].identity.key.clone()];
    next.inspect=inspect.policy.inspect.clone();
    let exhausted=knowledge_vector_core::source_retrieval::discover_source_vectors(&client,&next,"tenant").await.unwrap();
    assert!(exhausted.hits.is_empty());
    assert_eq!(exhausted.query_hash,discovered.query_hash);
    assert_eq!(exhausted.index_observation.unwrap().sections,after.sections);
    eprintln!("CI_SOURCE_SEARCH_CONTINUATION=PASS dense hybrid lexical discovery native_exclusions");
    let mut changed=discovery.clone();
    changed.pairs[0].negative=changed.pairs[0].positive.clone();
    assert!(changed.validate("tenant").is_err());
    changed=discovery.clone();changed.pairs[0].negative.key="missing".into();
    assert!(changed.validate("tenant").is_err());
    changed=discovery.clone();changed.examples[1].scope.topic_key="foreign".into();
    assert!(changed.validate("tenant").is_err());
    changed=discovery.clone();changed.examples[1].result_sha256="b".repeat(64);
    assert!(knowledge_vector_core::source_retrieval::discover_source_vectors(&client,&changed,"tenant").await.is_err());
    use truth_domain::vector_similarity::{SourceMatrixRequestV1,SimilarityPolicyV1};
    let matrix_request=SourceMatrixRequestV1 {
        references:discovery.examples.clone(),policy:SimilarityPolicyV1 {threshold_bps:7500},
    };
    let report=knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&matrix_request,"tenant").await.unwrap();
    assert_eq!(report.identities.len(),3);
    assert_eq!(report.compared_pairs,3);
    assert_eq!(report.pairs.len(),3);
    assert_eq!(report.groups.len(),2);
    assert_eq!(report.pairs.iter().filter(|p|p.cosine>=0.75).count(),1);
    assert!(report.pairs.iter().all(|p|p.same_source && !p.exact_text_match));
    let pairs = truth_domain::source_similarity_pairs::SourceSimilarityPairsV2::from_matrix(&report);
    assert_eq!(pairs.compared_pairs, 3);
    assert_eq!(pairs.matching_pairs, 1);
    assert_eq!(pairs.pairs.len(), 1);
    assert_eq!(pairs.read_analysis.revisions(), vec![report.analysis_revision.as_str()]);
    let mut changed=matrix_request.clone();changed.references.push(changed.references[0].clone());
    assert!(changed.validate("tenant").is_err());
    changed=matrix_request.clone();changed.references[1].scope.topic_key="foreign".into();
    assert!(changed.validate("tenant").is_err());
    changed=matrix_request.clone();changed.references[1].result_sha256="b".repeat(64);
    assert!(knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&changed,"tenant").await.is_err());
    assert!(matrix_request.report(&[vec![1.0,0.0],vec![0.0,1.0]],"tenant").is_err());
    vector_qdrant::delete_point_ids(&client,&collection,other_index.point_ids).await.unwrap();
    assert!(knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&matrix_request,"tenant").await.is_err());
    eprintln!("CI_SOURCE_MATRIX_QDRANT=PASS full_pair_coverage exact_vector_check complete_link duplicates_denied foreign_scope tamper missing");

    // More logical peer items than one Voyage request, from independently
    // stored batches. No source publication or paid provider required.
    let mut peer_refs=Vec::new();
    for batch in 0..2 {
        let mut peer=request.clone();
        peer.profile.mode=EmbeddingModeV1::Peer;
        peer.corpus=EmbeddingCorpusV1::Text {items:(0..9).map(|i|EmbeddingTextV1 {
            key:format!("query-{batch}-{i}"),text:format!("furniture query {batch} {i}"),source:None,
        }).collect()};
        let identities=peer.identities("tenant").unwrap();
        let peer_set=EmbeddingSetV1 {scope:peer.scope.clone(),profile:peer.profile,
            items:identities.into_iter().enumerate().map(|(i,identity)| {
                let mut vector=vec![0.0;256];vector[i%2]=1.0;EmbeddedItemV1 {identity,vector}
            }).collect()};
        let origin=if batch==0 {"1".repeat(64)} else {"2".repeat(64)};
        let bytes=serde_json::to_vec(&peer).unwrap();
        let receipt=EmbeddingReferenceV1::from_result(&bytes,&peer_set,&origin,"tenant").unwrap();
        persist_embedding_result(&client,&peer,&peer_set,&origin,"tenant").await.unwrap();
        peer_refs.push(receipt);
    }
    let peer_matrix=SourceMatrixRequestV1 {references:peer_refs.clone(),policy:SimilarityPolicyV1 {threshold_bps:9000}};
    let peer_report=knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&peer_matrix,"tenant").await.unwrap();
    assert_eq!(peer_report.identities.len(),18);
    assert_eq!(peer_report.compared_pairs,153);
    assert_eq!(peer_report.groups.len(),2);
    assert_eq!(peer_report.groups[0].len(),10);
    assert_eq!(peer_report.groups[1].len(),8);
    assert!(peer_report.pairs.iter().all(|p|!p.same_source));
    assert!(peer_report.pairs.iter().any(|p|p.left=="query-0-0" && p.right=="query-1-0" && p.cosine==1.0));
    // The same physical vector may be reused under a different logical key.
    let mut reused=read_embedding_reference(&client,&peer_refs[0],"tenant").await.unwrap();
    reused.items[0].identity.key="renamed-query".into();
    reused.items.truncate(1);
    let reused_ref=EmbeddingReferenceV1::from_addressed_result(b"renamed",&reused,&"3".repeat(64),
        vec![peer_refs[0].points[0].clone()],"tenant").unwrap();
    let mut reused_request=peer_matrix.clone();reused_request.references.push(reused_ref);
    let reused_report=knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&reused_request,"tenant").await.unwrap();
    assert_eq!(reused_report.compared_pairs,171);
    assert!(reused_report.pairs.iter().any(|p|p.left=="query-0-0" && p.right=="renamed-query" && p.exact_text_match && p.cosine==1.0));
    let mut mixed=peer_matrix.clone();mixed.references.push(reference.clone());
    assert!(mixed.validate("tenant").is_err());
    let mut duplicate=peer_matrix.clone();duplicate.references.push(peer_refs[0].clone());
    assert!(duplicate.validate("tenant").is_err());
    let mut changed=peer_matrix.clone();changed.references[0].result_sha256="b".repeat(64);
    assert!(knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&changed,"tenant").await.is_err());
    eprintln!("CI_PEER_MATRIX_QDRANT=PASS cross_batch 18_items 153_pairs exact_reuse 19_items 171_pairs");

    // Three complete native 32-item matrices cover every pair of a
    // 48-item corpus, including the cross-batch comparisons.
    use truth_domain::vector_similarity::{MatrixCorpusV1,MatrixCorpusProgressV1};
    let mut corpus_refs=Vec::new();
    for batch in 0..3 {
        let mut peer=request.clone();
        peer.profile.mode=EmbeddingModeV1::Peer;
        peer.corpus=EmbeddingCorpusV1::Text {items:(0..16).map(|i|EmbeddingTextV1 {
            key:format!("corpus-{batch}-{i:02}"),text:format!("semantic corpus {batch} {i}"),source:None,
        }).collect()};
        let identities=peer.identities("tenant").unwrap();
        let set=EmbeddingSetV1 {scope:peer.scope.clone(),profile:peer.profile,
            items:identities.into_iter().enumerate().map(|(i,identity)| {
                let mut vector=vec![0.0;256];vector[i%2]=1.0;EmbeddedItemV1 {identity,vector}
            }).collect()};
        let origin=format!("{:064x}",batch+100);
        let bytes=serde_json::to_vec(&peer).unwrap();
        let receipt=EmbeddingReferenceV1::from_result(&bytes,&set,&origin,"tenant").unwrap();
        persist_embedding_result(&client,&peer,&set,&origin,"tenant").await.unwrap();
        corpus_refs.push(receipt);
    }
    let corpus=MatrixCorpusV1 {references:corpus_refs,policy:SimilarityPolicyV1 {threshold_bps:9000}};
    let mut reports=Vec::new();
    for covered in [0,496,872] {
        let MatrixCorpusProgressV1::Pending {coverage,next_request}=corpus.assemble("tenant",&reports).unwrap() else {panic!("expected pending corpus")};
        assert_eq!(coverage.required_pairs,1128);
        assert_eq!(coverage.covered_pairs,covered);
        let report=knowledge_vector_core::source_retrieval::analyze_source_matrix(&client,&next_request,"tenant").await.unwrap();
        reports.push(report);
    }
    let MatrixCorpusProgressV1::Complete {coverage,groups,..}=corpus.assemble("tenant",&reports).unwrap() else {panic!("expected complete corpus")};
    assert_eq!(coverage.covered_pairs,1128);
    assert_eq!(coverage.confirmed_matrices,3);
    assert_eq!(groups.len(),2);
    assert_eq!(groups[0].len(),24);
    assert_eq!(groups[1].len(),24);
    eprintln!("CI_PEER_CORPUS_QDRANT=PASS 48_items 3_native_matrices 1128_unique_pairs complete_link");
    assert!(knowledge_vector_core::source_retrieval::discover_source_vectors(&client,&discovery,"tenant").await.is_err());
    eprintln!("CI_SOURCE_DISCOVERY_REFERENCE=PASS confirmed_readback example_exclusion invalid_pair foreign_scope tamper missing");
    let tampered=std::collections::BTreeMap::from([(receipt.point_ids[0].clone(),"different text".to_string())]);
    vector_qdrant::source_text_search::store_source_texts(&client,&collection,&tampered).await.unwrap();
    assert!(read_embedding_reference(&client,&reference,"tenant").await.is_err());
    assert!(Box::pin(search_source_vectors(&client,&collection,&search,&revisions,"tenant")).await.is_err());
    let correct=std::collections::BTreeMap::from([(receipt.point_ids[0].clone(),"Solid oak table".to_string())]);
    vector_qdrant::source_text_search::store_source_texts(&client,&collection,&correct).await.unwrap();
    assert_eq!(read_embedding_reference(&client,&reference,"tenant").await.unwrap(),set);
    let mut changed=reference.clone();changed.result_sha256="c".repeat(64);
    assert!(read_embedding_reference(&client,&changed,"tenant").await.is_err());
    changed=reference.clone();changed.items[0].text_hash="d".repeat(64);
    assert!(read_embedding_reference(&client,&changed,"tenant").await.is_err());
    assert!(read_embedding_reference(&client,&reference,"foreign").await.is_err());
    vector_qdrant::delete_point_ids(&client,&collection,receipt.point_ids).await.unwrap();
    assert!(read_embedding_reference(&client,&reference,"tenant").await.is_err());
    assert!(Box::pin(search_source_vectors(&client,&collection,&search,&revisions,"tenant")).await.unwrap().hits.is_empty());
    assert!(resolve_reuse(&client,&next_request,candidates,"tenant").await.is_err());
    eprintln!("CI_EMBEDDING_REUSE_QDRANT=PASS partial_readback new_lineage zero_missing tamper_denied missing_denied");
    eprintln!("CI_EMBEDDING_REFERENCE_QDRANT=PASS exact_storage reference_read index_in_place query source_lineage tamper_denied missing_denied");

    // Synthetic coordinates, real Qdrant. The multimodal storage space
    // must not share the text embedding collection or store source bytes.
    use knowledge_vector_core::multimodal_storage as mm;
    use truth_domain::vector_multimodal::{
        MultimodalContentV1, MultimodalItemV1, MultimodalMediaFormatV1,
        MultimodalMediaRefV1, MultimodalModelV1, MultimodalProfileV1,
        MultimodalReferenceV1, MultimodalRequestV1, MultimodalUsageV1,
    };
    let media_request = MultimodalRequestV1 {
        scope: request.scope.clone(),
        profile: MultimodalProfileV1 {
            model: MultimodalModelV1::VoyageMultimodal35,
            dimension: truth_domain::vector_embedding_contract::EmbeddingDimensionV1::D1024,
            mode: EmbeddingModeV1::Document,
        },
        items: vec![MultimodalItemV1 {
            key: "oak-photo".into(),
            content: vec![
                MultimodalContentV1::Text { text: "oak table".into() },
                MultimodalContentV1::Media {
                    asset: MultimodalMediaRefV1 {
                        content_hash: "a".repeat(64),
                        byte_length: 128,
                        format: MultimodalMediaFormatV1::Png,
                    },
                },
            ],
        }],
    };
    let mut media_vector = vec![0.0; 1024];
    media_vector[1] = 1.0;
    let media_vectors = vec![media_vector];
    let media_ref = MultimodalReferenceV1::from_result(
        &media_request, &"e".repeat(64), &media_vectors,
        MultimodalUsageV1 { text_tokens: 4, image_pixels: 560, video_pixels: 0, total_tokens: 5 },
        "tenant",
    ).unwrap();
    mm::check_storage(&client).await.unwrap();
    assert!(!client.collection_exists(mm::COLLECTION).await.unwrap());
    assert!(mm::read_result(&client, &media_request, &media_ref, "tenant").await.is_err());
    mm::prepare_storage(&client).await.unwrap();
    assert_ne!(mm::COLLECTION, collection);
    assert!(mm::persist_result(&client, &media_request, &media_ref, &media_vectors, "foreign").await.is_err());
    mm::persist_result(&client, &media_request, &media_ref, &media_vectors, "tenant").await.unwrap();
    assert_eq!(mm::read_result(&client, &media_request, &media_ref, "tenant").await.unwrap(), media_vectors);
    assert_eq!(mm::read_reference(&client, &media_ref, "tenant").await.unwrap(), media_vectors);
    use truth_domain::vector_multimodal::{MultimodalSearchV1, MultimodalSelectionV1};
    let mut query_request = media_request.clone();
    query_request.profile.mode = EmbeddingModeV1::Query;
    query_request.items[0].content.truncate(1);
    let query_ref = MultimodalReferenceV1::from_result(
        &query_request, &"1".repeat(64), &media_vectors,
        MultimodalUsageV1 { text_tokens: 4, image_pixels: 0, video_pixels: 0, total_tokens: 4 },
        "tenant",
    ).unwrap();
    mm::persist_result(&client, &query_request, &query_ref, &media_vectors, "tenant").await.unwrap();
    let mut excluded = media_request.clone();
    excluded.items[0].key = "unselected-image".into();
    let MultimodalContentV1::Media { asset } = &mut excluded.items[0].content[1] else { panic!("image fixture") };
    asset.content_hash = "b".repeat(64);
    let excluded_ref = MultimodalReferenceV1::from_result(
        &excluded, &"2".repeat(64), &media_vectors, media_ref.usage, "tenant",
    ).unwrap();
    mm::persist_result(&client, &excluded, &excluded_ref, &media_vectors, "tenant").await.unwrap();
    let mut search = MultimodalSearchV1 {
        query: query_ref.clone(), documents: vec![media_ref.clone()],
        selection: MultimodalSelectionV1::Image, limit: 10,
    };
    let hits = mm::search_confirmed(&client, &search, "tenant").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].identity.key, "oak-photo");
    assert_eq!(hits[0].dot_score, 1.0);
    {
        use truth_domain::scoped_multimodal_search::ScopedMultimodalSearchV2;
        let MultimodalContentV1::Media { asset } = &media_request.items[0].content[1] else { panic!("image fixture") };
        let mut scoped = ScopedMultimodalSearchV2 {
            corpus: MultimodalSearchV1 { documents: vec![excluded_ref.clone(), media_ref.clone()], ..search.clone() },
            allowed_assets: vec![asset.clone()],
        };
        assert!(mm::search_scoped_media(&client, &scoped, "foreign").await.is_err());
        let result = mm::search_scoped_media(&client, &scoped, "tenant").await.unwrap();
        assert_eq!((result.checked_documents, result.eligible_items), (2, 1));
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].result_sha256, media_ref.result_sha256);
        assert_eq!(result.hits[0].identity.key, "oak-photo");
        scoped.allowed_assets[0].byte_length += 1;
        assert!(mm::search_scoped_media(&client, &scoped, "tenant").await.unwrap().hits.is_empty());
        eprintln!("CI_STAGE3_MEDIA_V2=PASS exact allowed media version and incompatible lookalike excluded before ranking");
    }
    search.selection = MultimodalSelectionV1::Video;
    assert!(mm::search_confirmed(&client, &search, "tenant").await.unwrap().is_empty());
    search.documents.push(query_ref);
    assert!(mm::search_confirmed(&client, &search, "tenant").await.is_err());
    eprintln!("CI_MULTIMODAL_SEARCH=PASS text_to_image selected_receipt modality_filter query_exclusion");
    use truth_domain::vector_multimodal::{MultimodalSearchInputV1,MultimodalSearchPolicyV1};
    let input=MultimodalSearchInputV1 {
        query:search.query.clone(),
        policy:MultimodalSearchPolicyV1 {selection:MultimodalSelectionV1::Image,limit:1},
    };
    let mut corpus=vec![media_ref.clone(),excluded_ref.clone()];
    corpus.sort_by(|a,b|a.origin.cmp(&b.origin));
    let expected_key=corpus[0].items[0].key.clone();
    let mut scan=mm::MultimodalCorpusSearch::start(&client,input.clone(),"tenant").await.unwrap();
    for document in &corpus {
        scan.push_batch(&client,vec![document.clone()],"tenant").await.unwrap();
    }
    let report=scan.finish("tenant").unwrap();
    assert_eq!((report.checked_documents,report.checked_items,report.matching_items),(2,2,2));
    assert_eq!(report.hits.len(),1);
    assert_eq!(report.hits[0].identity.key,expected_key);
    let mut scan=mm::MultimodalCorpusSearch::start(&client,input.clone(),"tenant").await.unwrap();
    scan.push_batch(&client,vec![corpus[0].clone()],"tenant").await.unwrap();
    assert!(scan.push_batch(&client,vec![corpus[0].clone()],"tenant").await.is_err());
    assert!(scan.finish("tenant").is_err());
    let empty=mm::MultimodalCorpusSearch::start(&client,input,"tenant").await.unwrap().finish("tenant").unwrap();
    assert_eq!(empty.checked_documents,0);
    assert!(empty.hits.is_empty());
    eprintln!("CI_MULTIMODAL_CORPUS=PASS bounded_batches global_ties coverage duplicate_denied empty");

    let mut different = media_request.clone();
    different.items[0].content.reverse();
    assert!(mm::read_result(&client, &different, &media_ref, "tenant").await.is_err());
    let mut forged = media_ref.clone();
    forged.result_sha256 = "f".repeat(64);
    assert!(mm::read_result(&client, &media_request, &forged, "tenant").await.is_err());
    vector_qdrant::delete_point_ids(&client, mm::COLLECTION, vec![media_ref.point_id(0).unwrap()]).await.unwrap();
    assert!(mm::read_result(&client, &media_request, &media_ref, "tenant").await.is_err());
    eprintln!("CI_MULTIMODAL_QDRANT=PASS separate_space exact_storage no_create_on_read foreign_scope tamper missing");
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn knowledge_a13_native_bm25_and_rrf_grouped_scope() {
    use vector_qdrant::source_text_search::{
        prepare_source_text_indexes, search_source_text_grouped, SourceTextQuery,
    };
    use vector_qdrant::{
        connect_qdrant, ensure_dense_collection, search_dense_grouped, upsert_embedding_points,
        DenseEmbeddingPoint, Distance, Filter, Condition,
    };
    let server=QdrantHarness::start().await.unwrap();
    let client=connect_qdrant(&server.qdrant_url).await.unwrap();
    let collection="native_source_bm25";
    ensure_dense_collection(&client,collection,2,Distance::Dot).await.unwrap();
    prepare_source_text_indexes(&client,collection).await.unwrap();
    let point=|key:&str,text:&str,tenant:&str,indexed:&str,vector:Vec<f32>| DenseEmbeddingPoint {
        point_id:Uuid::new_v4().to_string(),vector,
        payload:std::collections::BTreeMap::from([
            ("item_key".into(),key.into()),("source_text".into(),text.into()),
            ("tenant_id".into(),tenant.into()),("source_indexed".into(),indexed.into()),
        ]),
    };
    let lexical=point("lexical","oak warranty oak","tenant","true",vec![0.0,1.0]);
    let semantic=point("semantic","furniture support","tenant","true",vec![1.0,0.0]);
    let both=point("both","oak warranty","tenant","true",vec![0.8,0.6]);
    let duplicate=point("both","oak warranty","tenant","true",vec![0.8,0.6]);
    let foreign=point("foreign","oak warranty oak","foreign","true",vec![1.0,0.0]);
    let inactive=point("inactive","oak warranty oak","tenant","false",vec![1.0,0.0]);
    upsert_embedding_points(&client,collection,vec![lexical,semantic,both,duplicate,foreign,inactive])
        .await.unwrap();
    let filter=Filter::must([
        Condition::matches("tenant_id","tenant".to_string()),
        Condition::matches("source_indexed","true".to_string()),
    ]);
    let keys=|points:Vec<vector_qdrant::ScoredPoint>|points.iter().map(|point|
        vector_qdrant::scored_point_payload_map(point)["item_key"].clone()).collect::<std::collections::BTreeSet<_>>();
    let dense=search_dense_grouped(&client,collection,vec![1.0,0.0],1,"item_key",filter.clone())
        .await.unwrap();
    assert_eq!(keys(dense),std::collections::BTreeSet::from(["semantic".to_string()]));
    let text=search_source_text_grouped(&client,collection,SourceTextQuery::Lexical {text:"oak warranty".into()},10,filter.clone()).await.unwrap();
    assert_eq!(text.len(),2);
    assert_eq!(keys(text),std::collections::BTreeSet::from(["both".to_string(),"lexical".to_string()]));
    let fused=search_source_text_grouped(&client,collection,SourceTextQuery::Hybrid {
        text:"oak warranty".into(),vector:vec![1.0,0.0],prefetch:10,
    },10,filter.clone()).await.unwrap();
    assert_eq!(fused.len(),3);
    assert_eq!(keys(fused),std::collections::BTreeSet::from(["both".to_string(),"lexical".to_string(),"semantic".to_string()]));
    // Even when the target is closest to lexical, the positive context
    // outranks the negative region. Native scores can be negative.
    let discovery=vector_qdrant::source_text_search::discover_source_grouped(
        &client,collection,vec![0.0,1.0],vec![(vec![1.0,0.0],vec![0.0,1.0])],10,filter.clone()
    ).await.unwrap();
    assert_eq!(discovery.len(),3);
    let ranked=discovery.iter().map(|p|vector_qdrant::scored_point_payload_map(p)["item_key"].clone()).collect::<Vec<_>>();
    assert_eq!(ranked.last().map(String::as_str),Some("lexical"));
    assert!(discovery[0].score>discovery[2].score);
    assert_eq!(keys(discovery),std::collections::BTreeSet::from(["both".to_string(),"lexical".to_string(),"semantic".to_string()]));
    assert!(vector_qdrant::source_text_search::discover_source_grouped(
        &client,collection,vec![1.0,0.0],vec![(vec![1.0,0.0],vec![1.0,0.0])],10,filter.clone()
    ).await.is_err());
    eprintln!("CI_QDRANT_NATIVE_DISCOVERY=PASS positive_negative target grouped scoped");
    let no_match=search_source_text_grouped(&client,collection,SourceTextQuery::Lexical {text:"unmatched-term-xyz".into()},10,filter).await.unwrap();
    assert!(no_match.is_empty());
    eprintln!("CI_QDRANT_NATIVE_BM25_RRF=PASS lexical dense hybrid grouping tenant_filter indexed_filter");
}
