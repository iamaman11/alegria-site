//! Conditional pure Publishing checks. Real materialization/readback and
//! current CMS authority remain independent effect-owner responsibilities.
use std::collections::{BTreeMap, BTreeSet};

pub use editorial_core::astro_snapshot;
pub use editorial_core::site_design::SiteDesignScopeV1;
pub use editorial_core::browser_quality;
pub use editorial_core::cms_review_contracts::{CmsApprovedRevisionV1, CmsRevisionIdentityV1};
pub use editorial_core::media_asset;
pub use editorial_core::operation_owner_schema_json::{
    prepare_publishing_effect, prepare_publishing_effect_invocation,
    prepare_publishing_materialization, publishing_candidate_hash, publishing_effect_contracts,
    publishing_effect_owner_schemas, publishing_start_source_bytes,
    validate_publishing_effect_request, PreparedPublishingEffectV1, PublishingEffectOutputV1,
    PublishingStartAuthorityV1,
};
use editorial_core::owner_pure_operations::EditorialContractEvidenceV1;
use editorial_core::publishing_contracts::{
    publishing_contract, publishing_key as key, validate_release_artifact,
};
pub use editorial_core::publishing_contracts::{
    validate_publishing_approval, validate_release_check, validate_release_delivery,
    validate_release_rollback, validate_release_verification, DeliveryReceiptV1,
    PreviewAssessmentV1, PreviewDiagnosticV1, PreviewStatusV1, PublicFileObservationV1,
    PublishedPageLineageV1, PublishingArtifactLineageV1, PublishingFailureV1,
    PublishingPageImpactV1, PublishingRebuildImpactV1, PublishingRebuildInputV1,
    PublishingSourceChangeV1, ReleaseAdmissionV1, ReleaseArtifactV1, ReleaseCheckInputV1,
    ReleaseDeliverInputV1, ReleasePreviewPageV1, ReleaseRollbackInputV1, ReleaseVerificationV1,
    ReleaseVerifyInputV1, RenderedCandidateV1, RenderedReleaseFileV1, RollbackReceiptV1,
};
pub use operation_protocol::owner_content_hash as publishing_content_hash;
#[cfg(test)]
use operation_protocol::owner_content_hash;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use scraper::{Html, Selector};
use seo_domain::render_preview::{validate_render_preview, RenderedPage};

const MAX_KEYS: usize = 4096;

/// Check actual generated HTML, not the source design or a caller assertion.
pub fn check_private_astro_page(
    snapshot: &astro_snapshot::AstroSiteSnapshotV1,
    page: &astro_snapshot::AstroPageSnapshotV1,
    html: &str,
) -> Result<(), PublishingFailureV1> {
    check_astro_page(snapshot, page, html, None)
}

/// Inspect actual public-mode HTML with the same authored-block checks.
pub fn check_astro_page(
    snapshot: &astro_snapshot::AstroSiteSnapshotV1,
    page: &astro_snapshot::AstroPageSnapshotV1,
    html: &str,
    origin: Option<&str>,
) -> Result<(), PublishingFailureV1> {
    use PublishingFailureV1 as F;
    let document = Html::parse_document(html);
    let select = |value: &str| Selector::parse(value).expect("static Astro selector");
    let body_selector = select("body");
    let body = document
        .select(&body_selector)
        .next()
        .ok_or(F::ContentMismatch)?;
    let design_revision = snapshot.design.summary.revision.to_string();
    if let Some(origin) = origin {
        let path = if page.url_path == "/" {
            "/"
        } else {
            page.url_path.trim_end_matches('/')
        };
        let canonical = format!("{origin}{path}");
        let links = document
            .select(&select("head link[rel=canonical]"))
            .collect::<Vec<_>>();
        if links.len() != 1
            || links[0].value().attr("href") != Some(canonical.as_str())
            || document
                .select(&select("head meta[name=robots]"))
                .next()
                .is_some()
            || ["data-site", "data-revision", "data-design-revision"]
                .iter()
                .any(|name| body.value().attr(name).is_some())
        {
            return Err(F::IdentityMismatch);
        }
    } else if body.value().attr("data-site") != Some(snapshot.design.scope.site_key.as_str())
        || body.value().attr("data-revision") != Some(page.revision.revision_id.as_str())
        || body.value().attr("data-design-revision") != Some(design_revision.as_str())
        || !document
            .select(&select("head meta[name=robots]"))
            .any(|element| element.value().attr("content") == Some("noindex,nofollow"))
    {
        return Err(F::IdentityMismatch);
    }
    let blocks = document
        .select(&select("main [data-block]"))
        .filter_map(|element| element.value().attr("data-block"))
        .collect::<Vec<_>>();
    if blocks
        != page
            .revision
            .content
            .blocks
            .iter()
            .map(|block| block.key.as_str())
            .collect::<Vec<_>>()
    {
        return Err(F::ContentMismatch);
    }
    Ok(())
}

pub struct ValidatePublishingPreview;

impl Operation for ValidatePublishingPreview {
    type Input = ReleaseArtifactV1;
    type Output = PreviewAssessmentV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.preview.validate",
            "seo_steps",
            &[("artifact", "publishing.release_artifact")],
            ("assessment", "publishing.preview_assessment"),
            None,
        )
    }
}

impl OwnerPureOperation for ValidatePublishingPreview {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        validate_release_artifact(input)?;
        let candidate = &input.candidate;
        let files = candidate
            .files
            .iter()
            .map(|file| (file.relative_path.as_str(), file.content.as_str()))
            .collect::<BTreeMap<_, _>>();
        let mut pages = Vec::new();
        let mut canonical_mismatch = false;
        let mut missing_dom_marker = false;
        let canonical_selector = Selector::parse("head link[rel]").expect("static selector");
        let links_selector =
            Selector::parse("body a[href], body area[href]").expect("static selector");
        let breadcrumb_selector = Selector::parse("body nav.breadcrumbs").expect("static selector");
        let schema_selector =
            Selector::parse("script[type='application/ld+json']").expect("static selector");
        let markers = [
            "html[lang]",
            "head title",
            "head meta[name='description'][content]",
            "body h1",
        ]
        .map(|value| Selector::parse(value).expect("static selector"));
        for page in &candidate.pages {
            let html = files
                .get(page.relative_path.as_str())
                .ok_or(PublishingFailureV1::ContentMismatch)?;
            let canonical = if page.canonical_url_path == "/" {
                "/"
            } else {
                page.canonical_url_path.trim_end_matches('/')
            };
            let canonical_url = format!("{}{}", candidate.base_url, canonical);
            let doc = Html::parse_document(html);
            let canonicals = doc
                .select(&canonical_selector)
                .filter(|element| {
                    element.value().attr("rel").is_some_and(|rel| {
                        rel.split_ascii_whitespace()
                            .any(|token| token.eq_ignore_ascii_case("canonical"))
                    })
                })
                .collect::<Vec<_>>();
            canonical_mismatch |= canonicals.len() != 1
                || canonicals[0].value().attr("href") != Some(canonical_url.as_str());
            missing_dom_marker |= markers
                .iter()
                .any(|marker| doc.select(marker).next().is_none());
            let actual_links = doc
                .select(&links_selector)
                .filter_map(|element| element.value().attr("href"))
                .collect::<BTreeSet<_>>();
            let required = &page.required_link_paths;
            let observed_links = required
                .iter()
                .filter(|path| actual_links.contains(path.as_str()))
                .count();
            pages.push(RenderedPage {
                rendered_html: html,
                has_breadcrumbs: doc.select(&breadcrumb_selector).next().is_some(),
                has_schema_markup: doc.select(&schema_selector).next().is_some(),
                required_link_count: required.len() as u32,
                rendered_link_count: observed_links as u32,
            });
        }
        let mut diagnostics = validate_render_preview(&pages)
            .into_iter()
            .map(|blocker| PreviewDiagnosticV1 {
                code: blocker.reason_code().into(),
                next_action: blocker.required_next_action().into(),
            })
            .collect::<Vec<_>>();
        if canonical_mismatch {
            diagnostics.push(PreviewDiagnosticV1 {
                code: "canonical_url_mismatch".into(),
                next_action: "Render the exact canonical URL for the preview page.".into(),
            });
        }
        if missing_dom_marker {
            let blocker = seo_domain::render_preview::RenderBlocker::MissingRequiredMarker;
            diagnostics.push(PreviewDiagnosticV1 {
                code: blocker.reason_code().into(),
                next_action: blocker.required_next_action().into(),
            });
        }
        diagnostics.sort_by(|a, b| a.code.cmp(&b.code));
        diagnostics.dedup_by(|a, b| a.code == b.code);
        Ok(PreviewAssessmentV1 {
            candidate_hash: input.candidate_hash.clone(),
            materialization_key: input.materialization_key.clone(),
            status: if diagnostics.is_empty() {
                PreviewStatusV1::ConditionallyReady
            } else {
                PreviewStatusV1::Blocked
            },
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            diagnostics,
        })
    }
}

/// Extract links only after matching every page to the exact HTTPS observation.
/// This is evidence extraction, not independent authority to certify a release.
/// The native finalization transaction corroborates the verification receipt.
pub fn extract_published_release_links(
    input: &ReleaseVerifyInputV1,
    proof: &ReleaseVerificationV1,
) -> Result<editorial_core::publishing_contracts::PublishedReleaseLinksV1, PublishingFailureV1> {
    use PublishingFailureV1 as F;
    validate_release_verification(input)?;
    if proof.delivery_key != input.delivery.delivery_key
        || proof.release.release_key != input.delivery.release_key
        || proof.release.revision != input.delivery.admission.revision
        || proof.release.scope_signature != input.delivery.admission.scope_signature
        || proof.release.candidate_hash != input.artifact.candidate_hash
        || !key(&proof.release.verification_key)
    {
        return Err(F::IdentityMismatch);
    }
    let candidate = &input.artifact.candidate;
    extract_verified_release_links(
        &candidate.base_url,
        &proof.delivery_key,
        &proof.release.verification_key,
        &input.artifact.candidate_hash,
        &candidate.pages,
        candidate
            .files
            .iter()
            .map(|file| (file.relative_path.as_str(), file.content.as_bytes())),
        &proof.observations,
    )
}

/// Shared evidence extraction for any exact, independently observed release.
/// Binary assets remain bytes; only the declared HTML documents are decoded.
/// A caller must separately establish durable verification authority.
pub fn extract_verified_release_links<'a>(
    origin: &str,
    delivery_key: &str,
    verification_key: &str,
    candidate_hash: &str,
    release_pages: &[ReleasePreviewPageV1],
    release_files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    proof_observations: &[PublicFileObservationV1],
) -> Result<editorial_core::publishing_contracts::PublishedReleaseLinksV1, PublishingFailureV1> {
    use editorial_core::publishing_contracts::{
        PublishedLinkTargetV1, PublishedMediaFileV1, PublishedPageLinksV1, PublishedReleaseLinksV1,
    };
    use PublishingFailureV1 as F;
    if release_pages.is_empty()
        || !key(delivery_key)
        || !key(verification_key)
        || !key(candidate_hash)
    {
        return Err(F::InvalidInput);
    }
    let base = url::Url::parse(origin).map_err(|_| F::InvalidPath)?;
    let normalize = |path: &str| {
        if path == "/" {
            "/".to_owned()
        } else {
            path.trim_end_matches('/').to_owned()
        }
    };
    let mut routes = BTreeMap::new();
    for page in release_pages {
        if routes
            .insert(normalize(&page.canonical_url_path), page)
            .is_some()
        {
            return Err(F::IdentityMismatch);
        }
    }
    let mut files = BTreeMap::new();
    for (path, bytes) in release_files {
        if files.insert(path, bytes).is_some() {
            return Err(F::IdentityMismatch);
        }
    }
    let mut observations = BTreeMap::new();
    for observation in proof_observations {
        if observations
            .insert(observation.relative_path.as_str(), observation)
            .is_some()
        {
            return Err(F::IdentityMismatch);
        }
    }
    let selector = Selector::parse("body a[href], body area[href]").expect("static selector");
    let base_selector = Selector::parse("base[href]").expect("static selector");
    let style_selector = Selector::parse("style").expect("static selector");
    let media_selector = Selector::parse(
        "img[src], audio[src], video[src], source[src], video[poster], link[rel=stylesheet][href]",
    )
    .expect("static selector");
    let mut pages = Vec::new();
    let mut links = 0_usize;
    for page in release_pages {
        let file = files
            .get(page.relative_path.as_str())
            .ok_or(F::ContentMismatch)?;
        let content_hash = publishing_content_hash(file);
        let observed = observations
            .get(page.relative_path.as_str())
            .ok_or(F::ContentMismatch)?;
        if observed.http_status != 200
            || observed.content_hash != content_hash
            || observed.byte_len != file.len() as u64
        {
            return Err(F::ContentMismatch);
        }
        let html = std::str::from_utf8(file).map_err(|_| F::ContentMismatch)?;
        let doc = Html::parse_document(html);
        let document_url = base
            .join(&page.canonical_url_path)
            .map_err(|_| F::InvalidPath)?;
        let resolution_base = match doc.select(&base_selector).next() {
            Some(element) => document_url
                .join(element.value().attr("href").ok_or(F::InvalidPath)?)
                .map_err(|_| F::InvalidPath)?,
            None => document_url,
        };
        let mut targets = BTreeSet::new();
        for element in doc.select(&selector) {
            let Some(href) = element.value().attr("href") else {
                continue;
            };
            let Ok(target) = resolution_base.join(href) else {
                continue;
            };
            if target.origin() != base.origin()
                || !target.username().is_empty()
                || target.password().is_some()
            {
                continue;
            }
            if let Some(other) = routes.get(&normalize(target.path())) {
                if other.page_node_key != page.page_node_key {
                    targets.insert(PublishedLinkTargetV1 {
                        page_node_key: other.page_node_key.clone(),
                        revision_id: other.revision_id.clone(),
                    });
                }
            }
        }
        let inline_style_hashes: BTreeSet<_> = doc
            .select(&style_selector)
            .map(|style| publishing_content_hash(style.text().collect::<String>().as_bytes()))
            .collect();
        let mut media_files = BTreeMap::new();
        for element in doc.select(&media_selector) {
            for attr in ["src", "poster", "href"] {
                let Some(reference) = element.value().attr(attr) else {
                    continue;
                };
                let Ok(resource) = resolution_base.join(reference) else {
                    continue;
                };
                if resource.origin() != base.origin()
                    || !resource.username().is_empty()
                    || resource.password().is_some()
                    || resource.query().is_some()
                {
                    continue;
                }
                let path = resource.path().trim_start_matches('/');
                let Some(media) = files.get(path) else {
                    continue;
                };
                if path.ends_with(".html")
                    || matches!(
                        path,
                        "sitemap.xml" | "robots.txt" | "alegria-static-manifest.json"
                    )
                {
                    continue;
                }
                let observation = observations.get(path).ok_or(F::ContentMismatch)?;
                let media_hash = publishing_content_hash(media);
                if observation.http_status != 200
                    || observation.content_hash != media_hash
                    || observation.byte_len != media.len() as u64
                {
                    return Err(F::ContentMismatch);
                }
                media_files.insert(
                    path.to_owned(),
                    PublishedMediaFileV1 {
                        relative_path: path.into(),
                        content_hash: media_hash,
                    },
                );
            }
        }
        links = links
            .saturating_add(targets.len())
            .saturating_add(inline_style_hashes.len())
            .saturating_add(media_files.len());
        if links > MAX_KEYS {
            return Err(F::InputTooLarge);
        }
        pages.push(PublishedPageLinksV1 {
            page_node_key: page.page_node_key.clone(),
            revision_id: page.revision_id.clone(),
            canonical_url_path: page.canonical_url_path.clone(),
            html_sha256: content_hash,
            targets: targets.into_iter().collect(),
            inline_style_hashes: inline_style_hashes.into_iter().collect(),
            media_files: media_files.into_values().collect(),
        });
    }
    pages.sort_by(|a, b| a.page_node_key.cmp(&b.page_node_key));
    Ok(PublishedReleaseLinksV1 {
        delivery_key: delivery_key.to_owned(),
        verification_key: verification_key.to_owned(),
        candidate_hash: candidate_hash.to_owned(),
        origin: origin.to_owned(),
        pages,
    })
}

pub struct DetectPublishingRebuildImpact;

impl Operation for DetectPublishingRebuildImpact {
    type Input = PublishingRebuildInputV1;
    type Output = PublishingRebuildImpactV1;
    type Failure = PublishingFailureV1;

    fn contract() -> OperationContract {
        publishing_contract(
            "publishing.rebuild_impact.detect",
            "seo_steps",
            &[
                ("change", "publishing.source_change"),
                ("lineage", "publishing.artifact_lineage"),
            ],
            ("impact", "publishing.rebuild_impact"),
            None,
        )
    }
}

impl OwnerPureOperation for DetectPublishingRebuildImpact {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use PublishingFailureV1 as F;
        if input.change.changed_dependency_keys.len() > MAX_KEYS
            || input.lineage.pages.len() > MAX_KEYS
        {
            return Err(F::InputTooLarge);
        }
        let mut changed = BTreeSet::new();
        for dependency in &input.change.changed_dependency_keys {
            if !key(dependency) || !changed.insert(dependency.as_str()) {
                return Err(F::InvalidInput);
            }
        }
        let mut page_ids = BTreeSet::new();
        let mut impacts = Vec::new();
        for page in &input.lineage.pages {
            if !key(&page.page_node_key)
                || !key(&page.revision_id)
                || !page_ids.insert(&page.page_node_key)
                || page.dependency_keys.len() > MAX_KEYS
            {
                return Err(F::InvalidInput);
            }
            let mut dependencies = BTreeSet::new();
            for dependency in &page.dependency_keys {
                if !key(dependency) || !dependencies.insert(dependency.as_str()) {
                    return Err(F::InvalidInput);
                }
            }
            let matched_dependencies = changed
                .intersection(&dependencies)
                .map(|dependency| (*dependency).to_owned())
                .collect::<Vec<_>>();
            if matched_dependencies.is_empty() {
                continue;
            }
            let trigger_type = seo_domain::rebuild::classify_trigger(&matched_dependencies);
            let priority = seo_domain::rebuild::trigger_priority(&trigger_type);
            impacts.push(PublishingPageImpactV1 {
                page_node_key: page.page_node_key.clone(),
                revision_id: page.revision_id.clone(),
                matched_dependencies,
                trigger_type,
                priority,
            });
        }
        impacts.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then(a.page_node_key.cmp(&b.page_node_key))
        });
        Ok(PublishingRebuildImpactV1 {
            impacts,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(html: &str) -> ReleaseArtifactV1 {
        let candidate = RenderedCandidateV1 {
            revision: CmsRevisionIdentityV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                draft_key: "draft".into(),
                revision_hash: "a".repeat(64),
            },
            decision_key: "decision".into(),
            scope_signature: "scope".into(),
            builder_version: "alegria_static_site_builder@5".into(),
            base_url: "https://example.test".into(),
            files: vec![RenderedReleaseFileV1 {
                relative_path: "guide/index.html".into(),
                content: html.into(),
                content_hash: owner_content_hash(html.as_bytes()),
            }],
            pages: vec![ReleasePreviewPageV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                canonical_url_path: "/guide".into(),
                relative_path: "guide/index.html".into(),
                required_link_paths: vec!["/target".into()],
            }],
        };
        ReleaseArtifactV1 {
            candidate_hash: publishing_candidate_hash(&candidate).unwrap(),
            candidate,
            materialization_key: "materialization".into(),
        }
    }

    fn verified_link_fixture() -> (ReleaseVerifyInputV1, ReleaseVerificationV1) {
        let html = r#"<html><head><style>body{color:red}</style></head><body>
            <img src="/assets/photo.svg">
            <img src="https://other.test/photo.svg">
            <img src="/assets/unobserved.svg">
            <a href="/target/">Target</a>
            <a href="https://example.test/target#section">Duplicate</a>
            <a href="../target?from=guide">Relative</a>
            <area href="/target" />
            <a href="https://other.test/target">External</a>
            <a href="/guide#self">Self</a>
            <a href="/unknown">Unknown</a>
            <!-- <a href="/unlinked">Comment</a> -->
            <span href="/unlinked">Not a link</span>
            </body></html>"#;
        let mut artifact = artifact(html);
        artifact
            .candidate
            .files
            .push(RenderedReleaseFileV1::from_text(
                "assets/photo.svg".into(),
                "<svg xmlns=\"http://www.w3.org/2000/svg\"/>".into(),
            ));
        for name in ["target", "unlinked"] {
            let path = format!("{name}/index.html");
            artifact
                .candidate
                .files
                .push(RenderedReleaseFileV1::from_text(
                    path.clone(),
                    "<html><body></body></html>".into(),
                ));
            artifact.candidate.pages.push(ReleasePreviewPageV1 {
                page_node_key: name.into(),
                revision_id: format!("{name}-r1"),
                canonical_url_path: format!("/{name}"),
                relative_path: path,
                required_link_paths: Vec::new(),
            });
        }
        artifact.candidate_hash = publishing_candidate_hash(&artifact.candidate).unwrap();
        let admission = ReleaseAdmissionV1 {
            admission_key: "admission".into(),
            revision: artifact.candidate.revision.clone(),
            decision_key: artifact.candidate.decision_key.clone(),
            scope_signature: artifact.candidate.scope_signature.clone(),
            candidate_hash: artifact.candidate_hash.clone(),
            materialization_key: artifact.materialization_key.clone(),
            checked_at: "checked".into(),
        };
        let delivery = DeliveryReceiptV1 {
            delivery_key: "delivery".into(),
            admission,
            release_key: "release".into(),
            activated_at: "activated".into(),
        };
        let proof = ReleaseVerificationV1 {
            delivery_key: delivery.delivery_key.clone(),
            release: editorial_core::publishing_contracts::VerifiedReleaseV1 {
                release_key: delivery.release_key.clone(),
                scope_signature: artifact.candidate.scope_signature.clone(),
                revision: artifact.candidate.revision.clone(),
                candidate_hash: artifact.candidate_hash.clone(),
                verification_key: "verification".into(),
                verified_at: "verified".into(),
            },
            observations: artifact
                .candidate
                .files
                .iter()
                .map(|file| PublicFileObservationV1 {
                    relative_path: file.relative_path.clone(),
                    content_hash: file.content_hash.clone(),
                    byte_len: file.content.len() as u64,
                    http_status: 200,
                })
                .collect(),
        };
        (ReleaseVerifyInputV1 { delivery, artifact }, proof)
    }

    #[test]
    fn published_links_require_exact_verified_html_and_deduplicate_real_targets() {
        let (input, proof) = verified_link_fixture();
        let result = extract_published_release_links(&input, &proof).unwrap();
        assert_eq!(result.pages.len(), 3);
        assert_eq!(result.pages[0].page_node_key, "page");
        assert_eq!(result.pages[0].targets.len(), 1);
        assert_eq!(result.pages[0].targets[0].page_node_key, "target");
        assert_eq!(result.pages[0].targets[0].revision_id, "target-r1");
        assert_eq!(
            result.pages[0].html_sha256,
            proof.observations[0].content_hash
        );
        assert!(result.pages[1..].iter().all(|page| page.targets.is_empty()));
        assert_eq!(
            result.pages[0].inline_style_hashes,
            [publishing_content_hash(b"body{color:red}")]
        );
        assert_eq!(result.pages[0].media_files.len(), 1);
        assert_eq!(
            result.pages[0].media_files[0].relative_path,
            "assets/photo.svg"
        );
        let mut forged_media = proof.clone();
        let media = forged_media
            .observations
            .iter_mut()
            .find(|observation| observation.relative_path == "assets/photo.svg")
            .unwrap();
        media.content_hash = "0".repeat(64);
        assert!(extract_published_release_links(&input, &forged_media).is_err());
        let mut missing = proof.clone();
        missing.observations.pop();
        assert!(extract_published_release_links(&input, &missing).is_err());
        let mut forged = proof.clone();
        forged.observations[0].content_hash = "0".repeat(64);
        assert!(extract_published_release_links(&input, &forged).is_err());
        let mut other = proof;
        other.release.candidate_hash = "0".repeat(64);
        assert!(extract_published_release_links(&input, &other).is_err());
    }

    #[test]
    fn verified_release_links_accept_exact_binary_media_and_external_stylesheet() {
        let html = b"<html><head><link rel='stylesheet' href='/_astro/main.css'></head><body><img src='/media/p.png'><a href='/other'>Other</a></body></html>";
        let other = b"<html><body>Other</body></html>";
        let css = b"body{color:red}";
        let image = [0x89, 0x50, 0x4e, 0x47, 0xff, 0x00];
        let files = [
            ("index.html", html.as_slice()),
            ("other/index.html", other.as_slice()),
            ("_astro/main.css", css.as_slice()),
            ("media/p.png", image.as_slice()),
        ];
        let pages = [
            ReleasePreviewPageV1 {
                page_node_key: "home".into(),
                revision_id: "r1".into(),
                canonical_url_path: "/".into(),
                relative_path: "index.html".into(),
                required_link_paths: Vec::new(),
            },
            ReleasePreviewPageV1 {
                page_node_key: "other".into(),
                revision_id: "r2".into(),
                canonical_url_path: "/other".into(),
                relative_path: "other/index.html".into(),
                required_link_paths: Vec::new(),
            },
        ];
        let mut observations: Vec<_> = files
            .iter()
            .map(|(path, bytes)| PublicFileObservationV1 {
                relative_path: (*path).into(),
                content_hash: publishing_content_hash(bytes),
                byte_len: bytes.len() as u64,
                http_status: 200,
            })
            .collect();
        let extract = |proof: &[PublicFileObservationV1]| {
            extract_verified_release_links(
                "https://example.test",
                "delivery",
                "verification",
                &"a".repeat(64),
                &pages,
                files,
                proof,
            )
        };
        let evidence = extract(&observations).unwrap();
        assert_eq!(evidence.pages[0].targets[0].revision_id, "r2");
        assert_eq!(evidence.pages[0].media_files.len(), 2);
        assert_eq!(
            evidence.pages[0].media_files[1].content_hash,
            publishing_content_hash(&image)
        );
        observations[3].content_hash = "0".repeat(64);
        assert!(extract(&observations).is_err());
    }

    #[test]
    fn exact_preview_bytes_reuse_existing_render_policy() {
        let html = r#"<!doctype html><html lang="en"><head><title>Guide</title><meta name="description" content="Guide"><link rel="canonical" href="https://example.test/guide"><script type="application/ld+json">{}</script></head><body><nav class="breadcrumbs"></nav><h1>Guide</h1><a href="/target">Target</a></body></html>"#;
        let input = artifact(html);
        let result = ValidatePublishingPreview::evaluate(&input).unwrap();
        assert_eq!(result.status, PreviewStatusV1::ConditionallyReady);
        assert_eq!(
            result.evidence_basis,
            EditorialContractEvidenceV1::CallerSupplied
        );
        let blocked = ValidatePublishingPreview::evaluate(&artifact(
            &html.replace("href=\"/target\"", "href=\"/other\""),
        ))
        .unwrap();
        assert_eq!(blocked.status, PreviewStatusV1::Blocked);
        assert!(blocked
            .diagnostics
            .iter()
            .any(|x| x.code == "missing_rendered_related_links"));
        let mut forged = input;
        forged.candidate.files[0].content.push_str("changed");
        assert_eq!(
            ValidatePublishingPreview::evaluate(&forged),
            Err(PublishingFailureV1::ContentMismatch)
        );
    }

    #[test]
    fn comments_and_non_links_cannot_satisfy_preview_evidence() {
        let html = r#"<!doctype html><html lang="en"><head><title>Guide</title><meta name="description" content="Guide"><link rel="canonical" href="https://example.test/guide"><script type="application/ld+json">{}</script></head><body><nav class="breadcrumbs"></nav><h1>Guide</h1><a href="/target">Target</a></body></html>"#;
        for (replacement, code) in [
            (
                html.replace(
                    r#"<a href="/target">Target</a>"#,
                    r#"<!-- <a href="/target">Target</a> -->"#,
                ),
                "missing_rendered_related_links",
            ),
            (
                html.replace(
                    r#"<a href="/target">Target</a>"#,
                    r#"<span href="/target">Target</span>"#,
                ),
                "missing_rendered_related_links",
            ),
            (
                html.replace(
                    r#"<link rel="canonical" href="https://example.test/guide">"#,
                    r#"<!-- <link rel="canonical" href="https://example.test/guide"> -->"#,
                ),
                "canonical_url_mismatch",
            ),
            (
                html.replace(
                    r#"<link rel="canonical" href="https://example.test/guide">"#,
                    r#"<link rel="canonical" href="https://example.test/guide"><link rel="canonical" href="https://example.test/other">"#,
                ),
                "canonical_url_mismatch",
            ),
            (
                html.replace("<h1>Guide</h1>", "<!-- <h1>Guide</h1> -->"),
                "missing_required_render_marker",
            ),
        ] {
            let result = ValidatePublishingPreview::evaluate(&artifact(&replacement)).unwrap();
            assert_eq!(result.status, PreviewStatusV1::Blocked);
            assert!(result.diagnostics.iter().any(|item| item.code == code));
        }
    }

    #[test]
    fn exact_dependency_intersection_and_existing_trigger_policy() {
        let input = PublishingRebuildInputV1 {
            change: PublishingSourceChangeV1 {
                changed_dependency_keys: vec!["template:timing".into()],
            },
            lineage: PublishingArtifactLineageV1 {
                pages: vec![
                    PublishedPageLineageV1 {
                        page_node_key: "one".into(),
                        revision_id: "v1".into(),
                        dependency_keys: vec!["template:timing".into()],
                    },
                    PublishedPageLineageV1 {
                        page_node_key: "two".into(),
                        revision_id: "v2".into(),
                        dependency_keys: vec!["truth:other".into()],
                    },
                ],
            },
        };
        let result = DetectPublishingRebuildImpact::evaluate(&input).unwrap();
        assert_eq!(result.impacts.len(), 1);
        assert_eq!(result.impacts[0].page_node_key, "one");
        assert_eq!(result.impacts[0].matched_dependencies, ["template:timing"]);
        assert_eq!(result.impacts[0].trigger_type, "template_change");
        assert_eq!(result.impacts[0].priority, 1);
        let mut duplicate = input;
        duplicate
            .lineage
            .pages
            .push(duplicate.lineage.pages[0].clone());
        assert_eq!(
            DetectPublishingRebuildImpact::evaluate(&duplicate),
            Err(PublishingFailureV1::InvalidInput)
        );
    }
}
