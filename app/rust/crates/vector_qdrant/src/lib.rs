use anyhow::{bail, Context, Result};
pub use qdrant_client::qdrant::{
    Condition, CountPointsBuilder, CreateCollectionBuilder, DeletePointsBuilder, Distance, Filter,
    PointStruct, PointsIdsList, ScoredPoint, SearchPointsBuilder, UpsertPointsBuilder,
    VectorParamsBuilder,
};
use qdrant_client::qdrant::{GetPointsBuilder, PointsOperationResponse, UpdateStatus};
pub use qdrant_client::{Payload, Qdrant};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::env;

pub mod projection_commands;
pub mod source_text_search;
pub use source_text_search::prepare_keyword_indexes;

/// Required by the starter and Worker. Test containers bootstrap this same
/// inventory. Physical presence alone does not establish projection readiness.
pub const REQUIRED_RETRIEVAL_COLLECTIONS: [&str; 7] = [
    "raw_chunks_4",
    "raw_chunks_ctx",
    "kb_canonical_4",
    "verified_rules_4",
    "editorial_topics_4",
    "seo_keyword_clusters_4",
    "whole_page_advisory_prototypes",
];

pub type AlegriaQdrantClient = Qdrant;

#[derive(Debug, Clone)]
pub struct DenseEmbeddingPoint {
    pub point_id: String,
    pub vector: Vec<f32>,
    pub payload: BTreeMap<String, String>,
}

pub async fn connect_qdrant(url: &str) -> Result<Qdrant> {
    let skip_compatibility = env::var("QDRANT_SKIP_COMPATIBILITY_CHECK")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false);
    let builder = if skip_compatibility {
        Qdrant::from_url(url).skip_compatibility_check()
    } else {
        Qdrant::from_url(url)
    };
    Ok(builder.build()?)
}

pub fn parse_distance(distance: &str) -> Result<Distance> {
    let d = distance.trim().to_ascii_lowercase();
    match d.as_str() {
        "cosine" => Ok(Distance::Cosine),
        "dot" => Ok(Distance::Dot),
        "euclid" => Ok(Distance::Euclid),
        "manhattan" => Ok(Distance::Manhattan),
        _ => bail!("unsupported qdrant distance: {distance}"),
    }
}

/// Every dense-vector entrypoint uses one provider-free preflight. In
/// particular, serde_json encodes non-finite floats as `null`; sending such
/// an embedding over REST could corrupt the attempted projection payload.
pub(crate) fn validate_dense_vector(vector: &[f32]) -> Result<()> {
    if vector.is_empty() {
        bail!("dense vector is empty");
    }
    if let Some(index) = vector.iter().position(|value| !value.is_finite()) {
        bail!("dense vector contains a non-finite component at index {index}");
    }
    Ok(())
}

pub async fn verify_keyword_indexes<'a>(
    client: &Qdrant,
    collection: &str,
    fields: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    use qdrant_client::qdrant::PayloadSchemaType;
    let schema = client
        .collection_info(collection)
        .await?
        .result
        .context("missing Qdrant payload schema")?
        .payload_schema;
    for field in fields {
        if !schema
            .get(field)
            .is_some_and(|entry| entry.data_type() == PayloadSchemaType::Keyword)
        {
            bail!("Qdrant keyword index missing or incompatible: {field}");
        }
    }
    Ok(())
}

pub fn normalize_payload(
    entity_type: &str,
    entity_key: &str,
    payload_value: Option<&Value>,
) -> Value {
    let mut merged = Map::new();
    if let Some(v) = payload_value {
        if let Some(obj) = v.as_object() {
            for (k, val) in obj {
                merged.insert(k.clone(), val.clone());
            }
        } else {
            merged.insert("source_payload".to_string(), v.clone());
        }
    }
    // Projection identity comes from the validated command, never from an
    // arbitrary nested payload. Preserve every other caller-supplied field.
    merged.insert(
        "entity_type".to_string(),
        Value::String(entity_type.to_string()),
    );
    merged.insert(
        "entity_key".to_string(),
        Value::String(entity_key.to_string()),
    );
    Value::Object(merged)
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn canonical_entity_identity_cannot_be_overwritten_by_projection_payload() {
        let supplied = serde_json::json!({
            "entity_type": "other_type",
            "entity_key": "other_key",
            "rule_instance_id": "fact-1",
            "source_key": "https://official.example/rule"
        });
        let payload = normalize_payload("rule_instance", "canonical-1", Some(&supplied));
        assert_eq!(payload["entity_type"], "rule_instance");
        assert_eq!(payload["entity_key"], "canonical-1");
        assert_eq!(payload["rule_instance_id"], "fact-1");
        assert_eq!(payload["source_key"], "https://official.example/rule");
        // Do not mutate the source or let subsequent retries drift identity.
        assert_eq!(supplied["entity_key"], "other_key");
        assert_eq!(
            normalize_payload("rule_instance", "canonical-1", Some(&supplied)),
            payload
        );
    }

    #[test]
    fn scalar_payload_is_preserved_but_cannot_replace_identity() {
        let supplied = serde_json::json!("source text");
        assert_eq!(
            normalize_payload("raw_section", "section-1", Some(&supplied)),
            serde_json::json!({
                "entity_type": "raw_section",
                "entity_key": "section-1",
                "source_payload": "source text"
            })
        );
        assert_eq!(
            normalize_payload("raw_section", "section-1", None),
            serde_json::json!({
                "entity_type": "raw_section",
                "entity_key": "section-1"
            })
        );
    }
}

pub async fn ensure_dense_collection(
    client: &Qdrant,
    collection_name: &str,
    vector_size: u64,
    distance: Distance,
) -> Result<()> {
    if vector_size == 0 {
        bail!("vector_size must be > 0");
    }
    if client.collection_exists(collection_name).await? {
        return Ok(());
    }

    client
        .create_collection(
            CreateCollectionBuilder::new(collection_name)
                .vectors_config(VectorParamsBuilder::new(vector_size, distance)),
        )
        .await
        .with_context(|| format!("failed to create qdrant collection: {collection_name}"))?;
    Ok(())
}

/// Validate the installed collection's actual single dense f32 vector
/// configuration. An existing name alone is not model compatibility.
pub async fn verify_dense_collection(
    client: &Qdrant,
    collection_name: &str,
    vector_size: u64,
    distance: Distance,
) -> Result<()> {
    use qdrant_client::qdrant::{vectors_config::Config, Datatype};
    let config = client
        .collection_info(collection_name)
        .await?
        .result
        .and_then(|info| info.config)
        .context("missing Qdrant collection configuration")?;
    let Some(Config::Params(params)) = config
        .params
        .and_then(|params| params.vectors_config)
        .and_then(|vectors| vectors.config)
    else {
        bail!("Qdrant collection must have one unnamed dense vector");
    };
    if params.size != vector_size
        || params.distance != distance as i32
        || !matches!(
            params.datatype.map(Datatype::try_from),
            None | Some(Ok(Datatype::Default | Datatype::Float32))
        )
        || params.multivector_config.is_some()
    {
        bail!("Qdrant collection vector profile mismatch: {collection_name}");
    }
    Ok(())
}

/// Prepare the collection for an admitted effect, then verify the actual
/// server configuration. No implicit dimension conversion or model fallback.
pub async fn ensure_checked_dense_collection(
    client: &Qdrant,
    collection_name: &str,
    vector_size: u64,
    distance: Distance,
) -> Result<()> {
    ensure_dense_collection(client, collection_name, vector_size, distance).await?;
    verify_dense_collection(client, collection_name, vector_size, distance).await
}

pub async fn ensure_default_dense_collection(
    client: &AlegriaQdrantClient,
    collection_name: &str,
    vector_size: u64,
) -> Result<()> {
    ensure_dense_collection(client, collection_name, vector_size, Distance::Cosine).await
}

pub async fn upsert_dense_point(
    _client: &Qdrant,
    collection_name: &str,
    point_id: &str,
    vector: Vec<f32>,
    payload_value: Value,
) -> Result<()> {
    validate_dense_vector(&vector)?;
    let rest_url = qdrant_rest_url_from_env();
    let endpoint = format!(
        "{}/collections/{}/points?wait=true",
        rest_url.trim_end_matches('/'),
        collection_name
    );
    let body = serde_json::json!({
        "points": [{
            "id": point_id,
            "vector": vector,
            "payload": payload_value,
        }]
    });
    let response = reqwest::Client::new()
        .put(&endpoint)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("failed qdrant REST upsert request: {endpoint}"))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        bail!(
            "failed qdrant REST upsert for collection={}, point_id={}, status={}, body={}",
            collection_name,
            point_id,
            status,
            text
        );
    }
    // A 2xx response is not an application acknowledgement. Qdrant can return
    // `acknowledged` for an operation that has only reached its WAL, or an
    // unexpected response shape. Both cases must propagate an error to the
    // dispatcher, never a successful delivery result.
    let response_body = response
        .bytes()
        .await
        .with_context(|| format!("failed to read qdrant REST upsert response: {endpoint}"))?;
    ensure_completed_rest_update(&response_body).with_context(|| {
        format!(
            "qdrant REST upsert completion unconfirmed for collection={}, point_id={}",
            collection_name, point_id
        )
    })
}

/// Qdrant's documented `wait=true` REST result contains `status: ok` and
/// `result.status: completed`. Neither HTTP success nor `acknowledged` proves
/// that the point is ready for search. Never infer success from missing fields.
fn ensure_completed_rest_update(bytes: &[u8]) -> Result<()> {
    let body: Value = serde_json::from_slice(bytes).context("invalid Qdrant update JSON")?;
    let status = body
        .get("status")
        .and_then(Value::as_str)
        .context("missing or non-string Qdrant response status")?;
    anyhow::ensure!(status == "ok", "Qdrant response status is not ok: {status}");
    let update_status = body
        .get("result")
        .and_then(Value::as_object)
        .and_then(|result| result.get("status"))
        .and_then(Value::as_str)
        .context("missing or non-string Qdrant result.status")?;
    anyhow::ensure!(
        update_status == "completed",
        "Qdrant update was not completed: {update_status}"
    );
    Ok(())
}

/// gRPC's counterpart of the REST completion check. In the generated proto,
/// `result` is optional and status may be unknown, acknowledged, rejected by
/// a clock fence or timed out. Only `Completed` is an applied effect.
fn ensure_completed_grpc_update(response: PointsOperationResponse) -> Result<()> {
    let update = response
        .result
        .context("missing Qdrant gRPC update result")?;
    anyhow::ensure!(
        update.status == UpdateStatus::Completed as i32,
        "Qdrant gRPC update was not completed: status={}",
        update.status
    );
    Ok(())
}

fn qdrant_rest_url_from_env() -> String {
    env::var("QDRANT_REST_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            let url =
                env::var("QDRANT_URL").unwrap_or_else(|_| "http://localhost:6333".to_string());
            if url.contains(":6334") {
                url.replace(":6334", ":6333")
            } else {
                url
            }
        })
}

pub async fn upsert_batch(
    client: &Qdrant,
    collection_name: &str,
    points: Vec<(String, Vec<f32>, Value)>,
) -> Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    let pts: Result<Vec<PointStruct>> = points
        .into_iter()
        .map(|(id, vec, payload)| {
            validate_dense_vector(&vec)?;
            let p: Payload = payload.try_into().context("failed to convert payload")?;
            Ok(PointStruct::new(id, vec, p))
        })
        .collect();
    let response = client
        .upsert_points(UpsertPointsBuilder::new(collection_name, pts?).wait(true))
        .await?;
    ensure_completed_grpc_update(response)
        .with_context(|| format!("qdrant batch upsert completion unconfirmed: {collection_name}"))
}

pub async fn upsert_batch_map(
    client: &Qdrant,
    collection_name: &str,
    points: Vec<(String, Vec<f32>, BTreeMap<String, String>)>,
) -> Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    let pts: Result<Vec<PointStruct>> = points
        .into_iter()
        .map(|(id, vec, payload_map)| {
            validate_dense_vector(&vec)?;
            let payload_value = serde_json::to_value(payload_map)
                .context("failed to serialize payload_map into json")?;
            let p: Payload = payload_value
                .try_into()
                .context("failed to convert payload_map")?;
            Ok(PointStruct::new(id, vec, p))
        })
        .collect();
    let response = client
        .upsert_points(UpsertPointsBuilder::new(collection_name, pts?).wait(true))
        .await?;
    ensure_completed_grpc_update(response).with_context(|| {
        format!("qdrant batch-map upsert completion unconfirmed: {collection_name}")
    })
}

pub async fn upsert_embedding_points(
    client: &AlegriaQdrantClient,
    collection_name: &str,
    points: Vec<DenseEmbeddingPoint>,
) -> Result<()> {
    let mapped = points
        .into_iter()
        .map(|point| (point.point_id, point.vector, point.payload))
        .collect();
    upsert_batch_map(client, collection_name, mapped).await
}

/// Compare the provider's canonical cosine vector against the submitted
/// direction. Qdrant normalizes cosine vectors when storing them.
fn normalized_dense_matches(expected: &[f32], actual: &[f32]) -> bool {
    let norm = expected
        .iter()
        .map(|&v| f64::from(v).powi(2))
        .sum::<f64>()
        .sqrt();
    norm.is_finite()
        && norm > 0.0
        && expected.len() == actual.len()
        && expected.iter().zip(actual).all(|(&want, &got)| {
            got.is_finite() && (f64::from(want) / norm - f64::from(got)).abs() <= 0.00001
        })
}

/// Read back the entire batch by its exact IDs over the same gRPC connection.
/// Missing, duplicated, foreign or mismatched points are not confirmation.
pub async fn verify_dense_embedding_points(
    client: &Qdrant,
    collection: &str,
    expected: &[DenseEmbeddingPoint],
) -> Result<bool> {
    use qdrant_client::qdrant::vector_output::Vector;
    if expected.is_empty() {
        return Ok(false);
    }
    let ids: Vec<qdrant_client::qdrant::PointId> = expected
        .iter()
        .map(|point| point.point_id.clone().into())
        .collect();
    let response = client
        .get_points(
            GetPointsBuilder::new(collection, ids)
                .with_payload(true)
                .with_vectors(true),
        )
        .await?;
    if response.result.len() != expected.len() {
        return Ok(false);
    }
    let mut unmatched: Vec<_> = expected.iter().collect();
    for actual in response.result {
        let Some(index) = unmatched
            .iter()
            .position(|point| actual.id == Some(point.point_id.clone().into()))
        else {
            return Ok(false);
        };
        let want = unmatched.swap_remove(index);
        let payload: Payload = actual.payload.into();
        let actual_payload: Value = payload.into();
        if actual_payload != serde_json::to_value(&want.payload)? {
            return Ok(false);
        }
        let Some(Vector::Dense(vector)) = actual.vectors.and_then(|v| v.get_vector()) else {
            return Ok(false);
        };
        if !normalized_dense_matches(&want.vector, &vector.data) {
            return Ok(false);
        }
    }
    Ok(unmatched.is_empty())
}

/// Read exact unnormalized vectors in the caller's identity order. The
/// expected descriptors contain only point IDs and immutable string payloads.
/// Used for paid artifacts stored in a Dot collection (no cosine transform).
pub async fn read_exact_dense_vectors(
    client: &Qdrant,
    collection: &str,
    expected: &[(String, BTreeMap<String, String>)],
) -> Result<Vec<Vec<f32>>> {
    read_dense_vectors(client, collection, expected, false, false, false).await
}

/// Permit the index activation marker and hash-checked source text only.
/// The paid vector identity remains immutable.
pub async fn read_indexable_dense_vectors(
    client: &Qdrant,
    collection: &str,
    expected: &[(String, BTreeMap<String, String>)],
    require_indexed: bool,
) -> Result<Vec<Vec<f32>>> {
    read_dense_vectors(client, collection, expected, true, require_indexed, false).await
}

/// The source index requires its exact lexical projection to exist.
pub async fn read_source_indexable_dense_vectors(
    client: &Qdrant,
    collection: &str,
    expected: &[(String, BTreeMap<String, String>)],
    require_indexed: bool,
) -> Result<Vec<Vec<f32>>> {
    read_dense_vectors(client, collection, expected, true, require_indexed, true).await
}

async fn read_dense_vectors(
    client: &Qdrant,
    collection: &str,
    expected: &[(String, BTreeMap<String, String>)],
    allow_indexed: bool,
    require_indexed: bool,
    require_source_text: bool,
) -> Result<Vec<Vec<f32>>> {
    use qdrant_client::qdrant::vector_output::Vector;
    if expected.is_empty() {
        bail!("empty vector artifact");
    }
    let ids: Vec<qdrant_client::qdrant::PointId> =
        expected.iter().map(|(id, _)| id.clone().into()).collect();
    let response = client
        .get_points(
            GetPointsBuilder::new(collection, ids)
                .with_payload(true)
                .with_vectors(true),
        )
        .await?;
    if response.result.len() != expected.len() {
        bail!("vector artifact point count mismatch");
    }
    let mut ordered = vec![None; expected.len()];
    for actual in response.result {
        let index = expected
            .iter()
            .position(|(id, _)| actual.id == Some(id.clone().into()))
            .context("foreign vector artifact point")?;
        let payload: Payload = actual.payload.into();
        let mut actual_payload: Value = payload.into();
        let marker = actual_payload
            .as_object_mut()
            .context("invalid vector artifact payload")?
            .remove("source_indexed");
        if marker.is_some()
            && (!allow_indexed
                || !expected[index].1.contains_key("item_key")
                || marker.as_ref().and_then(Value::as_str) != Some("true"))
        {
            bail!("invalid vector source index marker");
        }
        let text = actual_payload
            .as_object_mut()
            .context("invalid vector artifact payload")?
            .remove(source_text_search::SOURCE_TEXT_FIELD);
        if let Some(text) = &text {
            let text = text.as_str().context("invalid source text projection")?;
            if !allow_indexed
                || !expected[index].1.contains_key("item_key")
                || expected[index].1.get("text_hash").map(String::as_str)
                    != Some(blake3::hash(text.as_bytes()).to_hex().as_str())
            {
                bail!("source text projection hash mismatch");
            }
        }
        if (require_indexed && marker.is_none())
            || (require_source_text && text.is_none())
            || ordered[index].is_some()
            || actual_payload != serde_json::to_value(&expected[index].1)?
        {
            bail!("vector artifact identity mismatch");
        }
        let Some(Vector::Dense(vector)) = actual.vectors.and_then(|v| v.get_vector()) else {
            bail!("missing dense artifact vector");
        };
        validate_dense_vector(&vector.data)?;
        ordered[index] = Some(vector.data);
    }
    ordered
        .into_iter()
        .map(|vector| vector.context("missing vector artifact point"))
        .collect()
}

/// Activate source search on existing points, without writing a vector.
pub async fn mark_source_points_indexed(
    client: &Qdrant,
    collection: &str,
    ids: &[String],
) -> Result<()> {
    use qdrant_client::qdrant::SetPayloadPointsBuilder;
    if ids.is_empty() {
        bail!("empty source index activation");
    }
    let payload: Payload = serde_json::json!({"source_indexed": "true"}).try_into()?;
    let response = client
        .set_payload(
            SetPayloadPointsBuilder::new(collection, payload)
                .points_selector(PointsIdsList {
                    ids: ids.iter().map(|id| id.clone().into()).collect(),
                })
                .wait(true),
        )
        .await?;
    ensure_completed_grpc_update(response)
}

/// Exact native count. Scope/filter construction remains the owner's job.
pub async fn count_filtered_points(
    client: &Qdrant,
    collection: &str,
    filter: Filter,
) -> Result<u64> {
    Ok(client
        .count(
            CountPointsBuilder::new(collection)
                .filter(filter)
                .exact(true),
        )
        .await?
        .result
        .context("missing Qdrant count result")?
        .count)
}

/// One hit per canonical source identity, even when overlapping paid
/// requests produced independently addressed immutable artifacts.
pub async fn search_dense_grouped(
    client: &Qdrant,
    collection: &str,
    vector: Vec<f32>,
    limit: u64,
    group_by: &str,
    filter: Filter,
) -> Result<Vec<ScoredPoint>> {
    use qdrant_client::qdrant::QueryPointGroupsBuilder;
    validate_dense_vector(&vector)?;
    let result = client
        .query_groups(
            QueryPointGroupsBuilder::new(collection, group_by)
                .query(vector)
                .limit(limit)
                .group_size(1u64)
                .filter(filter)
                .with_payload(true),
        )
        .await?
        .result
        .context("missing Qdrant grouped query result")?;
    result
        .groups
        .into_iter()
        .map(|group| {
            if group.hits.len() != 1 {
                bail!("unexpected Qdrant source group size");
            }
            group.hits.into_iter().next().context("missing source hit")
        })
        .collect()
}

#[cfg(test)]
mod dense_readback_tests {
    use super::normalized_dense_matches;

    #[test]
    fn exact_direction_requires_finite_normalized_coordinates() {
        assert!(normalized_dense_matches(&[3.0, 4.0], &[0.6, 0.8]));
        assert!(!normalized_dense_matches(&[3.0, 4.0], &[3.0, 4.0]));
        assert!(!normalized_dense_matches(&[3.0, 4.0], &[0.8, 0.6]));
        assert!(!normalized_dense_matches(&[3.0, 4.0], &[f32::NAN, 0.8]));
        assert!(!normalized_dense_matches(&[3.0, 4.0], &[0.6]));
        assert!(!normalized_dense_matches(&[0.0, 0.0], &[0.0, 0.0]));
    }
}

pub async fn delete_point_ids(
    client: &AlegriaQdrantClient,
    collection_name: &str,
    point_ids: Vec<String>,
) -> Result<()> {
    if point_ids.is_empty() {
        return Ok(());
    }
    let response = client
        .delete_points(
            DeletePointsBuilder::new(collection_name)
                .points(PointsIdsList {
                    ids: point_ids.into_iter().map(Into::into).collect(),
                })
                .wait(true),
        )
        .await
        .with_context(|| format!("failed qdrant delete for collection={collection_name}"))?;
    ensure_completed_grpc_update(response).with_context(|| {
        format!("qdrant delete completion unconfirmed for collection={collection_name}")
    })
}

#[cfg(test)]
mod qdrant_completion_tests {
    use super::*;
    use qdrant_client::qdrant::UpdateResult;

    #[test]
    fn rest_accepts_only_explicit_completed_result() {
        let completed =
            br#"{"status":"ok","result":{"operation_id":7,"status":"completed"},"time":0.01}"#;
        assert!(ensure_completed_rest_update(completed).is_ok());
        for response in [
            br#"{"status":"ok","result":{"status":"acknowledged"}}"#.as_slice(),
            br#"{"status":"ok","result":{"status":"wait_timeout"}}"#,
            br#"{"status":"error","result":{"status":"completed"}}"#,
            br#"{"status":"ok","result":{}}"#,
            br#"{"status":"ok","result":null}"#,
            br#"{"result":{"status":"completed"}}"#,
            br#"{"status":"ok","result":{"status":2}}"#,
            br#"[]"#,
            br#"not JSON"#,
        ] {
            assert!(ensure_completed_rest_update(response).is_err());
        }
    }

    #[test]
    fn grpc_accepts_only_completed_update_status() {
        let result = |status| PointsOperationResponse {
            result: Some(UpdateResult {
                operation_id: Some(7),
                status,
            }),
            ..Default::default()
        };
        assert!(ensure_completed_grpc_update(result(UpdateStatus::Completed as i32)).is_ok());
        for status in [
            UpdateStatus::UnknownUpdateStatus,
            UpdateStatus::Acknowledged,
            UpdateStatus::ClockRejected,
            UpdateStatus::WaitTimeout,
        ] {
            assert!(ensure_completed_grpc_update(result(status as i32)).is_err());
        }
        assert!(ensure_completed_grpc_update(PointsOperationResponse::default()).is_err());
        assert!(ensure_completed_grpc_update(result(999)).is_err());
    }
}

pub async fn search_dense(
    client: &Qdrant,
    collection: &str,
    vector: Vec<f32>,
    limit: u64,
    filter: Option<Filter>,
) -> Result<Vec<ScoredPoint>> {
    validate_dense_vector(&vector)?;
    // Callers consume entity_key/retrieval_text to map neighbors and rerank;
    // Qdrant omits point payloads unless they are explicitly requested.
    let mut builder = SearchPointsBuilder::new(collection, vector, limit).with_payload(true);
    if let Some(f) = filter {
        builder = builder.filter(f);
    }
    let resp = client
        .search_points(builder)
        .await
        .with_context(|| format!("qdrant search failed for collection={collection}"))?;
    Ok(resp.result)
}

#[cfg(test)]
mod dense_vector_contract_tests {
    use super::validate_dense_vector;

    #[test]
    fn every_dense_vector_must_have_only_finite_components() {
        assert!(validate_dense_vector(&[0.0, -1.25, 3.4]).is_ok());
        for invalid in [
            vec![],
            vec![f32::NAN],
            vec![f32::INFINITY],
            vec![-1.0, f32::NEG_INFINITY],
        ] {
            assert!(validate_dense_vector(&invalid).is_err());
        }
    }
}

/// Expected immutable source evidence for one physical Qdrant point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChunkReadbackPoint {
    pub point_id: String,
    pub section_id: String,
    pub content_hash: String,
}

fn raw_chunk_points_match(expected: &[RawChunkReadbackPoint], actual: &[Value]) -> bool {
    use std::collections::{BTreeMap, BTreeSet};
    if expected.is_empty() || expected.len() != actual.len() {
        return false;
    }
    let expected_by_id = expected
        .iter()
        .map(|point| (point.point_id.as_str(), point))
        .collect::<BTreeMap<_, _>>();
    if expected_by_id.len() != expected.len() {
        return false;
    }
    let mut seen = BTreeSet::new();
    for point in actual {
        let Some(id) = point.get("id").and_then(Value::as_str) else {
            return false;
        };
        let Some(want) = expected_by_id.get(id) else {
            return false;
        };
        if !seen.insert(id)
            || point.pointer("/payload/section_id").and_then(Value::as_str)
                != Some(want.section_id.as_str())
            || point
                .pointer("/payload/content_hash")
                .and_then(Value::as_str)
                != Some(want.content_hash.as_str())
        {
            return false;
        }
    }
    true
}

/// Compare exact point IDs, section IDs and content hashes against live Qdrant.
/// A collection's mere existence or old SQL timestamp cannot certify evidence.
pub async fn verify_raw_chunk_readback(
    collection: &str,
    expected: &[RawChunkReadbackPoint],
) -> Result<bool> {
    if expected.is_empty() {
        return Ok(false);
    }
    let url = format!(
        "{}/collections/{}/points",
        qdrant_rest_url_from_env().trim_end_matches('/'),
        collection
    );
    let client = reqwest::Client::new();
    // A retained corpus can span thousands of sections. Bound each provider
    // request, while still requiring an exact match for every expected point.
    for chunk in expected.chunks(128) {
        let ids = chunk
            .iter()
            .map(|point| point.point_id.as_str())
            .collect::<Vec<_>>();
        let response = client
            .post(&url)
            .timeout(std::time::Duration::from_secs(8))
            .json(&serde_json::json!({
                "ids": ids,
                "with_payload": ["section_id", "content_hash"],
                "with_vector": false
            }))
            .send()
            .await
            .with_context(|| format!("Qdrant raw evidence readback failed: {collection}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("Qdrant raw evidence readback HTTP {status}: {collection}");
        }
        let body: Value = response.json().await?;
        let actual = body
            .get("result")
            .and_then(Value::as_array)
            .context("Qdrant raw evidence readback missing points array")?;
        if !raw_chunk_points_match(chunk, actual) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod raw_chunk_readback_tests {
    use super::*;

    #[test]
    fn immutable_raw_points_require_exact_ids_and_source_hashes() {
        let expected = vec![RawChunkReadbackPoint {
            point_id: "point-1".into(),
            section_id: "1223".into(),
            content_hash: "source-hash".into(),
        }];
        let actual = serde_json::json!([{
            "id": "point-1",
            "payload": {"section_id": "1223", "content_hash": "source-hash"}
        }]);
        let good = actual.as_array().unwrap();
        assert!(raw_chunk_points_match(&expected, good));
        assert!(!raw_chunk_points_match(&[], good));
        assert!(!raw_chunk_points_match(&expected, &[]));
        assert!(!raw_chunk_points_match(
            &expected,
            &[serde_json::json!({
                "id": "point-1",
                "payload": {"section_id": "1223", "content_hash": "stale"}
            })]
        ));
        assert!(!raw_chunk_points_match(
            &expected,
            &[serde_json::json!({
                "id": "point-other",
                "payload": {"section_id": "1223", "content_hash": "source-hash"}
            })]
        ));
        assert!(!raw_chunk_points_match(
            &expected,
            &[serde_json::json!({
                "id": "point-1",
                "payload": {"section_id": "older", "content_hash": "source-hash"}
            })]
        ));
        let duplicated = vec![expected[0].clone(), expected[0].clone()];
        assert!(!raw_chunk_points_match(&duplicated, good));
        let two = vec![
            expected[0].clone(),
            RawChunkReadbackPoint {
                point_id: "point-2".into(),
                section_id: "1224".into(),
                content_hash: "other-hash".into(),
            },
        ];
        let both = serde_json::json!([
            {"id": "point-2", "payload": {"section_id": "1224", "content_hash": "other-hash"}},
            {"id": "point-1", "payload": {"section_id": "1223", "content_hash": "source-hash"}}
        ]);
        assert!(raw_chunk_points_match(&two, both.as_array().unwrap()));
        assert!(!raw_chunk_points_match(&two, good));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRuleReadbackPoint {
    pub point_id: String,
    pub rule_instance_id: String,
    pub context_key: String,
    pub concept_key: String,
    pub source_key: String,
}

fn verified_rule_points_match(expected: &[VerifiedRuleReadbackPoint], actual: &[Value]) -> bool {
    use std::collections::{BTreeMap, BTreeSet};
    if expected.is_empty() || expected.len() != actual.len() {
        return false;
    }
    let by_id = expected
        .iter()
        .map(|point| (point.point_id.as_str(), point))
        .collect::<BTreeMap<_, _>>();
    if by_id.len() != expected.len() {
        return false;
    }
    let mut seen = BTreeSet::new();
    for point in actual {
        let Some(id) = point.get("id").and_then(Value::as_str) else {
            return false;
        };
        let Some(want) = by_id.get(id) else {
            return false;
        };
        if !seen.insert(id)
            || point
                .pointer("/payload/rule_instance_id")
                .and_then(Value::as_str)
                != Some(want.rule_instance_id.as_str())
            || point
                .pointer("/payload/context_key")
                .and_then(Value::as_str)
                != Some(want.context_key.as_str())
            || point
                .pointer("/payload/concept_key")
                .and_then(Value::as_str)
                != Some(want.concept_key.as_str())
            || point.pointer("/payload/source_key").and_then(Value::as_str)
                != Some(want.source_key.as_str())
        {
            return false;
        }
    }
    true
}

/// Check the actual Qdrant fact point against the verified canonical SQL fact.
pub async fn verify_verified_rule_readback(expected: &[VerifiedRuleReadbackPoint]) -> Result<bool> {
    if expected.is_empty() {
        return Ok(false);
    }
    let url = format!(
        "{}/collections/verified_rules_4/points",
        qdrant_rest_url_from_env().trim_end_matches('/')
    );
    for chunk in expected.chunks(128) {
        let ids = chunk
            .iter()
            .map(|point| point.point_id.as_str())
            .collect::<Vec<_>>();
        let response = reqwest::Client::new()
            .post(&url)
            .timeout(std::time::Duration::from_secs(8))
            .json(&serde_json::json!({
                "ids": ids,
                "with_payload": ["rule_instance_id", "context_key", "concept_key", "source_key"],
                "with_vector": false
            }))
            .send()
            .await
            .context("Qdrant verified rule readback failed")?;
        let status = response.status();
        if !status.is_success() {
            bail!("Qdrant verified rule readback HTTP {status}");
        }
        let body: Value = response.json().await?;
        let actual = body
            .get("result")
            .and_then(Value::as_array)
            .context("Qdrant verified rule readback missing result array")?;
        if !verified_rule_points_match(chunk, actual) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod verified_rule_readback_tests {
    use super::*;
    #[test]
    fn verified_fact_requires_matching_live_source_context_and_id() {
        let want = vec![VerifiedRuleReadbackPoint {
            point_id: "point-a".into(),
            rule_instance_id: "fact-a".into(),
            context_key: "ES|tourist||BY".into(),
            concept_key: "standard_tourist_eligibility".into(),
            source_key: "https://official.example/rule".into(),
        }];
        let good = serde_json::json!([{"id":"point-a","payload":{
            "rule_instance_id":"fact-a", "context_key":"ES|tourist||BY",
            "concept_key":"standard_tourist_eligibility",
            "source_key":"https://official.example/rule"}}]);
        let actual = good.as_array().unwrap();
        assert!(verified_rule_points_match(&want, actual));
        assert!(!verified_rule_points_match(&[], actual));
        assert!(!verified_rule_points_match(&want, &[]));
        for field in [
            "id",
            "rule_instance_id",
            "context_key",
            "concept_key",
            "source_key",
        ] {
            let mut bad = actual.clone();
            let obj = bad[0].as_object_mut().unwrap();
            if field == "id" {
                obj.insert(field.into(), Value::String("wrong".into()));
            } else {
                obj.get_mut("payload")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert(field.into(), Value::String("wrong".into()));
            }
            assert!(!verified_rule_points_match(&want, &bad), "{field}");
        }
        assert!(!verified_rule_points_match(
            &[want[0].clone(), want[0].clone()],
            actual
        ));
    }
}

pub fn scored_point_payload_value(point: &ScoredPoint) -> Value {
    let payload: Payload = point.payload.clone().into();
    payload.into()
}

pub fn scored_point_payload_map(point: &ScoredPoint) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let payload = scored_point_payload_value(point);
    if let Some(obj) = payload.as_object() {
        for (k, v) in obj {
            let value = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            out.insert(k.clone(), value);
        }
    }
    out
}
