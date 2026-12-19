// Private native Publishing runtime adapter. Only an authenticated owner
// may supply the canonical execution scope and invoke these functions.
// This file installs no Temporal route or SQL LOGIN privilege.

/// Native media and public browser observation share the existing owner.
/// Astro release effects use the site-scoped adapter exclusively.
#[cfg(unix)]
pub async fn execute_native_publication_runtime(
    tenant: &str,
    context: &str,
    root: &ReleasePath,
    prepared: seo_steps::publishing_operations::PreparedPublishingEffectV1,
    browser_egress: Option<&seo_steps::publishing_operations::browser_quality::BrowserEgressAuthorityV1>,
) -> Result<seo_steps::publishing_operations::PublishingEffectOutputV1,
             seo_steps::publishing_operations::PublishingFailureV1> {
    use seo_steps::publishing_operations::{
        PreparedPublishingEffectV1 as P, PublishingEffectOutputV1 as O, PublishingFailureV1 as F,
    };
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
        request @ (P::ImageRendition(_) | P::AssetVariant(_)) => {
            let (input, pin) = match request {
                P::ImageRendition(input) => (input, None),
                P::AssetVariant(v) => (Box::new(v.transform), Some((v.asset_key, v.asset_revision))),
                _ => unreachable!(),
            };
            if input.site.context() != context || !input.site.valid_for(tenant) {
                return Err(F::AuthorityMissing);
            }
            let root = root.to_path_buf();
            let tenant = tenant.to_owned();
            let render = if pin.is_some() {
                media_asset_store::reuse_or_render_variant
            } else {
                media_asset_store::render_image_rendition
            };
            let result = tokio::task::spawn_blocking(move || {
                use media_asset_store::ImageRenditionFailureV1 as E;
                render(&root, &tenant, &input)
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
            if let Some((asset_key, asset_revision)) = pin {
                use seo_steps::publishing_operations::media_asset::AssetVariantManifest;
                Ok(O::AssetVariant(Box::new(AssetVariantManifest {
                    asset_key, asset_revision, image: result,
                })))
            } else {
                Ok(O::ImageRendition(Box::new(result)))
            }
        }
        P::PinnedBuild(_) | P::PinnedPreview(_) | P::AstroPreview(_)
        | P::AstroPageRead(_)
        | P::AstroObserve(_)
        | P::AstroReleasePrepare(_)
        | P::AstroReleaseCheck(_)
        | P::AstroReleaseDeliver(_)
        | P::AstroReleaseVerify(_) => Err(F::AuthorityMissing),
    }
}

