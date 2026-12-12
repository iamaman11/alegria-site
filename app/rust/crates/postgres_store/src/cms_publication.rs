//! Canonical PostgreSQL transaction for an independently verified Astro release.
//! No filesystem, provider transport, Temporal SDK or alternate CMS writer.
use crate::runtime_outbox_write::{cms_event_outbox, outbox_emit_many_in_tx};
use contracts::generated::alegria::sync::v1::SeoCmsEventPayload;
use editorial_core::astro_snapshot::{
    AstroDeliveryReceiptV1, AstroReleaseVerificationV1, PageRouteActionV1, PageRouteReceiptV1,
};
use editorial_core::publishing_contracts::PublishedReleaseLinksV1;
use sqlx::types::Json;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, thiserror::Error)]
pub enum AstroFinalizationError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error("Astro canonical Outbox rejected: {0}")]
    Outbox(primitives::errors::DomainError),
    #[error("Astro finalization identity differs")]
    IdentityMismatch,
}

#[derive(serde::Serialize)]
struct PageEvent {
    page_key: String,
    revision_id: String,
    event_key: String,
    outbox_idempotency_key: String,
    outbox_payload_hash: String,
}

// Validate graph evidence against the exact public byte proof before any
// database mutation. Link extraction remains the responsibility of the
// publication owner, which has independently corroborated the actual HTML.
fn links_match_proof(links: &PublishedReleaseLinksV1, proof: &AstroReleaseVerificationV1) -> bool {
    if links.delivery_key != proof.delivery_key
        || links.verification_key != proof.release.verification_key
        || links.candidate_hash != proof.release.candidate_hash
        || links.pages.is_empty()
    {
        return false;
    }
    let observations: BTreeMap<_, _> = proof
        .observations
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect();
    let pages: BTreeMap<_, _> = links
        .pages
        .iter()
        .map(|page| (page.page_node_key.as_str(), page.revision_id.as_str()))
        .collect();
    if observations.len() != proof.observations.len() || pages.len() != links.pages.len() {
        return false;
    }
    let matches_file = |path: &str, hash: &str| {
        observations.get(path).is_some_and(|file| {
            file.http_status == 200 && file.byte_len > 0 && file.content_hash == hash
        })
    };
    links.pages.iter().all(|page| {
        let path = if page.canonical_url_path == "/" {
            "index.html".to_owned()
        } else {
            format!("{}/index.html", page.canonical_url_path.trim_matches('/'))
        };
        matches_file(&path, &page.html_sha256)
            && page
                .media_files
                .iter()
                .all(|file| matches_file(&file.relative_path, &file.content_hash))
            && page.targets.iter().all(|target| {
                target.page_node_key != page.page_node_key
                    && pages.get(target.page_node_key.as_str())
                        == Some(&target.revision_id.as_str())
            })
    })
}

/// Persist the exact independently observed link evidence, CMS revisions and
/// all canonical protobuf events in the caller's existing transaction.
/// The caller owns provider readback and the site output lock. The SQL
/// finalizer rechecks admission, observations, identities and authored state.
#[allow(clippy::too_many_arguments)]
pub async fn finalize_astro_site_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    receipt: &AstroDeliveryReceiptV1,
    proof: &AstroReleaseVerificationV1,
    links: &PublishedReleaseLinksV1,
    uri: &str,
    run_id: &str,
    already_finalized: bool,
) -> Result<bool, AstroFinalizationError> {
    if !links_match_proof(links, proof) {
        return Err(AstroFinalizationError::IdentityMismatch);
    }
    let root_event = format!("cms-published-{}", receipt.delivery_key);
    let Json(plans): Json<Vec<PageRouteReceiptV1>> = sqlx::query_scalar(
        "SELECT approved_payload->'route_plans' FROM pipeline.publishing_release_admissions_v1 WHERE admission_key=$1",
    )
    .bind(&receipt.admission.admission_key)
    .fetch_one(&mut **tx)
    .await?;
    // The verified link set contains exactly the same document identities
    // as the manifest. Sort here so all callers use the canonical event order.
    let mut pages: Vec<_> = links.pages.iter().collect();
    pages.sort_by(|a, b| a.page_node_key.cmp(&b.page_node_key));
    let mut subjects: Vec<_> = pages
        .iter()
        .map(|page| {
            (
                page.page_node_key.as_str(),
                page.revision_id.as_str(),
                "seo_page_published",
                "published",
            )
        })
        .collect();
    let mut retired: Vec<_> = plans
        .iter()
        .filter(|plan| plan.plan.action == PageRouteActionV1::Retire)
        .collect();
    retired.sort_by(|a, b| a.page.page_key.cmp(&b.page.page_key));
    subjects.extend(retired.iter().map(|plan| {
        (
            plan.page.page_key.as_str(),
            plan.plan.content_revision.as_str(),
            "seo_page_deprecated",
            "deprecated",
        )
    }));
    let mut events = Vec::with_capacity(subjects.len());
    let mut outbox = Vec::with_capacity(subjects.len());
    for (index, (page_key, revision_id, event_type, verdict)) in subjects.into_iter().enumerate() {
        let event_key = if index == 0 {
            root_event.clone()
        } else {
            format!("{root_event}-{index}")
        };
        let scope_signature: String = sqlx::query_scalar(
            "SELECT p.scope_signature FROM site.cms_pages p
             JOIN site.site_scopes s USING(scope_signature)
             JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
             WHERE p.page_node_key=$1 AND 'site|'||s.site_key=$2 AND o.tenant_id=$3",
        )
        .bind(page_key)
        .bind(context)
        .bind(tenant)
        .fetch_one(&mut **tx)
        .await?;
        let event = SeoCmsEventPayload {
            event_key: event_key.clone(),
            event_type: event_type.into(),
            page_node_key: page_key.into(),
            scope_signature,
            revision_id: revision_id.into(),
            actor_role: "seo_system".into(),
            causal_step: "publishing.release.verify_astro".into(),
            occurred_at: proof.release.verified_at.clone(),
            payload_version: "seo_cms_event@1".into(),
            metadata: HashMap::from([("verdict".into(), verdict.into())]),
        };
        let envelope = cms_event_outbox(&event, run_id);
        events.push(PageEvent {
            page_key: page_key.into(),
            revision_id: revision_id.into(),
            event_key,
            outbox_idempotency_key: envelope.idempotency_key.clone(),
            outbox_payload_hash: primitives::hash::blake3_hex(envelope.payload_bytes()),
        });
        outbox.push(envelope);
    }
    let (event_key, inserted): (String, bool) = sqlx::query_as(
        "SELECT * FROM pipeline.finalize_astro_publishing_release_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(tenant)
    .bind(context)
    .bind(origin)
    .bind(Json(receipt))
    .bind(Json(proof))
    .bind(uri)
    .bind(Json(links))
    .bind(run_id)
    .bind(Json(&events))
    .fetch_one(&mut **tx)
    .await?;
    if event_key != root_event || inserted == already_finalized {
        return Err(AstroFinalizationError::IdentityMismatch);
    }
    if inserted
        && outbox_emit_many_in_tx(tx, &outbox)
            .await
            .map_err(AstroFinalizationError::Outbox)?
            != outbox.len() as i64
    {
        return Err(AstroFinalizationError::IdentityMismatch);
    }
    Ok(inserted)
}
