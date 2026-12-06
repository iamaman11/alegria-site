//! Conditional pure Publishing checks. Real materialization/readback and
//! current CMS authority remain independent effect-owner responsibilities.
use std::collections::{BTreeMap, BTreeSet};

pub use editorial_core::cms_review_contracts::{CmsApprovedRevisionV1, CmsRevisionIdentityV1};
pub use editorial_core::browser_quality;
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
use seo_domain::render_preview::{validate_render_preview, RenderedPage};

const MAX_KEYS: usize = 4096;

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
        for page in &candidate.pages {
            let html = files
                .get(page.relative_path.as_str())
                .ok_or(PublishingFailureV1::ContentMismatch)?;
            let canonical = if page.canonical_url_path == "/" {
                "/"
            } else {
                page.canonical_url_path.trim_end_matches('/')
            };
            let canonical_url =
                format!("{}{}", candidate.base_url, canonical).replace('&', "&amp;");
            canonical_mismatch |=
                !html.contains(&format!("<link rel=\"canonical\" href=\"{canonical_url}\""));
            let required = &page.required_link_paths;
            let observed_links = required
                .iter()
                .filter(|path| html.contains(&format!("href=\"{}\"", path.replace('&', "&amp;"))))
                .count();
            pages.push(RenderedPage {
                rendered_html: html,
                has_breadcrumbs: html.contains("<nav class=\"breadcrumbs\""),
                has_schema_markup: html.contains("<script type=\"application/ld+json\">"),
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
            diagnostics.sort_by(|a, b| a.code.cmp(&b.code));
        }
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
