use postgres_store::planning_projection::{
    blank_as_none, encode_payload, make_idempotency_key, non_empty, seo_graph_projection_event,
    seo_graph_projection_event_with_revision, seo_qdrant_projection_event,
};

fn owned_blank_as_none(value: &str) -> Option<String> {
    blank_as_none(value).map(ToOwned::to_owned)
}

fn scope_fields(scope: Option<&SeoScopePayload>, fallback_scope_signature: &str) -> ScopeFields {
    let scope_signature = scope
        .and_then(|s| blank_as_none(&s.scope_signature))
        .unwrap_or(fallback_scope_signature)
        .to_string();
    let market = scope
        .and_then(|s| blank_as_none(&s.market))
        .unwrap_or("global")
        .to_string();
    let locale = scope
        .and_then(|s| blank_as_none(&s.locale))
        .unwrap_or("und")
        .to_string();

    ScopeFields {
        scope_signature,
        market,
        locale,
        country_code: scope.and_then(|s| owned_blank_as_none(&s.country_code)),
        visa_type: scope.and_then(|s| owned_blank_as_none(&s.visa_type)),
        applicant_profile: scope.and_then(|s| owned_blank_as_none(&s.applicant_profile)),
    }
}

async fn upsert_runtime_blob<T: RuntimeProtoPayload>(
    pool: &PgPool,
    run_id: &str,
    field_name: &str,
    value: &T,
) -> Result<(), DomainError> {
    let mut conn = pool.acquire().await.map_err(classify_sqlx)?;
    upsert_runtime_blob_on_conn(&mut *conn, run_id, field_name, value).await
}

// Draft assembly shares a single database transaction with its large payload
// and projections. Reuse this writer without checking out a second connection.
async fn upsert_runtime_blob_on_conn<T: RuntimeProtoPayload>(
    conn: &mut sqlx::PgConnection,
    run_id: &str,
    field_name: &str,
    value: &T,
) -> Result<(), DomainError> {
    let uuid = Uuid::parse_str(run_id)
        .map_err(|e| contract_violation(format!("invalid run_id uuid: {e}")))?;
    let (payload_bytes, payload_hash) = encode_runtime_payload(value)?;
    sqlx::query(
        r#"
        INSERT INTO pipeline.execution_run_blobs
            (run_id, field_name, payload_type, schema_version, payload_bytes, payload_hash)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (run_id, field_name) DO UPDATE
        SET payload_type = EXCLUDED.payload_type,
            schema_version = EXCLUDED.schema_version,
            payload_bytes = EXCLUDED.payload_bytes,
            payload_hash = EXCLUDED.payload_hash,
            updated_at = now()
        "#,
    )
    .bind(uuid)
    .bind(field_name)
    .bind(T::payload_type())
    .bind(T::schema_version())
    .bind(payload_bytes)
    .bind(payload_hash)
    .execute(&mut *conn)
    .await
    .map_err(classify_sqlx)?;
    Ok(())
}

async fn upsert_runtime_json_blob(
    pool: &PgPool,
    run_id: &str,
    field_name: &str,
    payload_type: &str,
    value: &Value,
) -> Result<(), DomainError> {
    let uuid = Uuid::parse_str(run_id)
        .map_err(|e| contract_violation(format!("invalid run_id uuid: {e}")))?;
    let payload_bytes =
        serde_json::to_vec(value).map_err(|e| contract_violation(format!("json encode: {e}")))?;
    let payload_hash = primitives::hash::blake3_hex(&payload_bytes);
    sqlx::query(
        r#"
        INSERT INTO pipeline.execution_run_blobs
            (run_id, field_name, payload_type, schema_version, payload_bytes, payload_hash)
        VALUES ($1, $2, $3, 1, $4, $5)
        ON CONFLICT (run_id, field_name) DO UPDATE
        SET payload_type = EXCLUDED.payload_type,
            payload_bytes = EXCLUDED.payload_bytes,
            payload_hash = EXCLUDED.payload_hash,
            updated_at = now()
        "#,
    )
    .bind(uuid)
    .bind(field_name)
    .bind(payload_type)
    .bind(payload_bytes)
    .bind(payload_hash)
    .execute(pool)
    .await
    .map_err(classify_sqlx)?;
    Ok(())
}
