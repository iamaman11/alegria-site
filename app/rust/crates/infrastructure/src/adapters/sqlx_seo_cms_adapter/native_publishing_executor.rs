// Private native Publishing runtime adapter. Only an authenticated owner
// may supply the canonical execution scope and invoke these functions.
// This file installs no Temporal route or SQL LOGIN privilege.

/// Reconstruct approval from the canonical CMS receipt, never from a caller's
/// rendered HTML. A matching content hash alone is not write authority.
async fn materialize_current_native_candidate_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    root: &ReleasePath,
    candidate: &seo_steps::publishing_operations::RenderedCandidateV1,
) -> Result<seo_steps::publishing_operations::ReleaseArtifactV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{CmsApprovedRevisionV1, PublishingFailureV1 as F};
    if candidate.base_url != origin {
        return Err(F::IdentityMismatch);
    }
    let Json(approved): Json<CmsApprovedRevisionV1> = sqlx::query_scalar(
        "SELECT jsonb_build_object('revision',req.input_payload->'revision','decision',dec.result_payload)
         FROM pipeline.cms_review_receipts_v1 dec
         JOIN pipeline.cms_review_receipts_v1 req ON req.execution_key=dec.request_key
         WHERE dec.operation_id='cms.review.decision.commit'
           AND req.operation_id='cms.review.request'
           AND dec.tenant_id=$1 AND req.tenant_id=$1
           AND dec.context_key=$2 AND req.context_key=$2
           AND dec.result_payload->>'decision_key'=$3
           AND dec.result_payload #> '{checked,request,candidate}'=$4
           AND dec.result_payload #>> '{checked,decision,decision}'='approved'",
    ).bind(tenant).bind(context).bind(&candidate.decision_key).bind(Json(&candidate.revision))
        .fetch_one(&mut **tx).await.map_err(|_| F::AuthorityMissing)?;
    let actual = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
        tx, tenant, context, origin, &approved,
    ).await?;
    if &actual != candidate {
        return Err(F::StaleRelease);
    }
    materialize_publishing_candidate(root, candidate)
}

/// The publication_runtime operations use the existing renderer,
/// immutable storage and Cloudflare delivery adapter. The PostgreSQL-owned
/// admission operation is deliberately rejected at this entry.
#[cfg(unix)]
pub async fn execute_native_publication_runtime(
    pool: &PgPool,
    tenant: &str,
    context: &str,
    origin: &str,
    root: &ReleasePath,
    canonical_run: uuid::Uuid,
    prepared: seo_steps::publishing_operations::PreparedPublishingEffectV1,
    browser_egress: Option<&seo_steps::publishing_operations::browser_quality::BrowserEgressAuthorityV1>,
    delivery: &dyn PublicReleaseDelivery,
) -> Result<seo_steps::publishing_operations::PublishingEffectOutputV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        PreparedPublishingEffectV1 as P, PublishingEffectOutputV1 as O, PublishingFailureV1 as F,
    };
    // Local, site-scoped media does not have a public origin yet. Keep
    // external publication checks on the other operations, not on file I/O.
    if !matches!(
        &prepared,
        P::InspectMedia(_) | P::MaterializeMedia(_) | P::ImageRendition(_)
    ) {
        publication_origin(origin).map_err(|_| F::InvalidInput)?;
    }
    match prepared {
        P::ObserveBrowser(input) => {
            let observed = crate::adapters::playwright_rs_adapter::observe(&input, tenant, browser_egress).await?;
            Ok(O::BrowserObservation(Box::new(observed)))
        }
        P::InspectMedia(input) => {
            let root = root.to_path_buf();
            let tenant = tenant.to_owned();
            let context = context.to_owned();
            let result = tokio::task::spawn_blocking(move || {
                crate::adapters::media_asset_adapter::inspect(&root, &tenant, &context, &input.source)
            })
            .await
            .map_err(|_| F::StorageUnavailable)??;
            Ok(O::MediaInspection(Box::new(result)))
        }
        P::MaterializeMedia(input) => {
            let root = root.to_path_buf();
            let tenant = tenant.to_owned();
            let context = context.to_owned();
            let result = tokio::task::spawn_blocking(move || {
                crate::adapters::media_asset_adapter::materialize(
                    &root,
                    &tenant,
                    &context,
                    &input.source,
                )
            })
            .await
            .map_err(|_| F::StorageUnavailable)??;
            Ok(O::MediaManifest(Box::new(result)))
        }
        P::ImageRendition(input) => {
            if input.site.context() != context || !input.site.valid_for(tenant) {
                return Err(F::AuthorityMissing);
            }
            let root = root.to_path_buf();
            let tenant = tenant.to_owned();
            let result = tokio::task::spawn_blocking(move || {
                use media_asset_store::ImageRenditionFailureV1 as E;
                media_asset_store::render_image_rendition(&root, &tenant, &input)
                    .map_err(|error| {
                        tracing::warn!(?error, "native image rendition failed");
                        match error {
                            E::Storage(error) => F::from(error),
                            E::ResourceLimit => F::InputTooLarge,
                            E::UnsupportedFormat | E::AnimatedImage |
                            E::UnsupportedColorProfile | E::TransparentJpeg => F::InvalidInput,
                            E::DecodeFailed => F::ContentMismatch,
                            E::EncodeFailed => F::StorageUnavailable,
                            E::ReadbackMismatch => F::ReadbackMismatch,
                        }
                    })
            })
            .await
            .map_err(|_| F::StorageUnavailable)??;
            Ok(O::ImageRendition(Box::new(result)))
        }
        P::AstroPreview(_)
        | P::AstroPageRead(_)
        | P::AstroObserve(_)
        | P::AstroReleasePrepare(_)
        | P::AstroReleaseCheck(_)
        | P::AstroReleaseDeliver(_)
        | P::AstroReleaseVerify(_) => Err(F::AuthorityMissing),
        P::Render(approved) => {
            let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
            let candidate = static_site_builder_adapter::render_native_publishing_candidate_in_tx(
                &mut tx, tenant, context, origin, &approved,
            ).await?;
            tx.commit().await.map_err(|_| F::StorageUnavailable)?;
            Ok(O::Candidate(Box::new(candidate)))
        }
        P::Materialize(candidate) => {
            let mut tx = pool.begin().await.map_err(|_| F::StorageUnavailable)?;
            let artifact = materialize_current_native_candidate_in_tx(
                &mut tx, tenant, context, origin, root, &candidate,
            ).await?;
            tx.commit().await.map_err(|_| F::StorageUnavailable)?;
            Ok(O::Artifact(Box::new(artifact)))
        }
        P::Deliver(input) => {
            let receipt = deliver_native_publishing_release(
                pool, tenant, context, origin, root, canonical_run, &input, delivery,
            ).await?;
            Ok(O::Delivery(Box::new(receipt)))
        }
        P::Verify(input) => {
            let proof = verify_and_finalize_native_publishing_release(
                pool, tenant, context, origin, root, &canonical_run.to_string(), &input, delivery,
            ).await?;
            Ok(O::Verification(Box::new(proof)))
        }
        P::Rollback(input) => {
            let receipt = rollback_native_publishing_release(
                pool, tenant, context, origin, root, &canonical_run.to_string(), &input, delivery,
            ).await?;
            Ok(O::Rollback(Box::new(receipt)))
        }
        P::Check(_) => Err(F::AuthorityMissing),
    }
}

/// PostgreSQL-owned admission adapter. The runtime verifies exact physical
/// storage before the canonical PG transaction; the independent PG owner
/// must ultimately call this via its restricted authenticated boundary.
/// No other Publishing effect is admitted here.
pub async fn execute_native_publishing_admission_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    context: &str,
    origin: &str,
    root: &ReleasePath,
    prepared: seo_steps::publishing_operations::PreparedPublishingEffectV1,
) -> Result<seo_steps::publishing_operations::PublishingEffectOutputV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        PreparedPublishingEffectV1 as P, PublishingEffectOutputV1 as O, PublishingFailureV1 as F,
    };
    let P::Check(input) = prepared else {
        return Err(F::AuthorityMissing);
    };
    let admission = record_native_publishing_admission_in_tx(
        tx, tenant, context, origin, root, &input,
    ).await?;
    Ok(O::Admission(Box::new(admission)))
}
