//! Shared deterministic editorial rendering for provider and manual owners.
//! No HTTP clients, SQL access, external calls or execution authority.
//! Legacy candidate construction retains its historical output shape;
//! typed candidates use the same domain evidence policy and canonical body.

use std::collections::BTreeMap;

use contracts::generated::alegria::temporal::v1::{
    ClaimLedgerEntry, EditorialDraftGenerateInputPayload, LlmDraftCandidate, LlmDraftRequest,
    RenderedContentBlock, SeoDraftSectionState,
};
use editorial_domain::editorial::{factual_role, support_traceability_label};
use primitives::errors::DomainError;

use crate::editorial_wire::block_plan as planned_content_blocks;
use crate::editorial_wire::supports_for_role;

const DETERMINISTIC_PROMPT_VERSION: &str = "editorial_prompt@1";

#[derive(Debug, Clone, Default)]
pub struct GeneratedSections {
    pub sections: BTreeMap<String, String>,
    pub seo_title: String,
    pub seo_meta_description: String,
    pub claims: Option<BTreeMap<String, Vec<GeneratedEditorialClaim>>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GeneratedEditorialClaim {
    pub support_ref: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_spans: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EditorialMetadata {
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TypedEditorialResponse {
    pub claims: BTreeMap<String, Vec<GeneratedEditorialClaim>>,
    pub metadata: EditorialMetadata,
}

pub fn validated_metadata_field(key: &str, value: &str) -> Result<String, DomainError> {
    let value = value.trim();
    let chars = value.chars().count();
    let (min, max) = if key == "title" { (15, 110) } else { (45, 190) };
    if chars < min
        || chars > max
        || value
            .chars()
            .any(|ch| matches!(ch, '<' | '>' | '\n' | '\r' | '\0'))
    {
        return Err(DomainError::ValidationFailure {
            message: format!("editorial metadata {key} failed length/plain-text checks"),
        });
    }
    Ok(value.to_string())
}

/// A neutral review heading is not a factual or subject-specific claim.
pub fn draft_review_heading(locale: &str) -> &'static str {
    match locale.split(['-', '_']).next().unwrap_or(locale) {
        "ru" => "Редакционный черновик",
        "pl" => "Szkic redakcyjny",
        "es" => "Borrador editorial",
        _ => "Editorial draft for review",
    }
}

pub const EDITORIAL_SYSTEM_INSTRUCTION: &str =
    "Use only the supplied support for the requested subject. Preserve scope and qualifications. Never invent facts. Return the required JSON object.";

pub fn build_deterministic_candidate(
    input: &EditorialDraftGenerateInputPayload,
    provider_key: &str,
    model_key: &str,
) -> Result<LlmDraftCandidate, DomainError> {
    let Some(request) = input.request.as_ref() else {
        return Err(DomainError::ValidationFailure {
            message: "editorial draft generation requires LlmDraftRequest".to_string(),
        });
    };
    let Some(brief) = request.editorial_brief.as_ref() else {
        return Err(DomainError::ValidationFailure {
            message: "editorial draft generation requires EditorialBrief".to_string(),
        });
    };
    let mut markdown = String::new();
    let mut sections = Vec::new();
    let mut claim_ledger = Vec::new();
    let mut content_blocks = Vec::new();
    let page_node_key = &brief.page_node_key;
    let headline = draft_review_heading(&brief.locale_code);
    markdown.push_str(&format!("# {headline}\n\n"));
    let block_plan = planned_content_blocks(
        &brief.section_templates,
        &brief.verified_support,
        &brief.required_links,
    );
    for block in &block_plan {
        let supports = supports_for_role(&brief.verified_support, &block.section_role);
        let heading = block.heading.clone();
        let mut body = String::new();
        if block.section_role == "related_pages" {
            for link in &brief.required_links {
                body.push_str("- ");
                body.push_str(&link.link_role);
                body.push_str(" -> ");
                body.push_str(&link.target_page_key);
                body.push('\n');
            }
            // If there are no already-published internal targets, never
            // invent them: render unique exact HTTPS URLs of VERIFIED
            // primary sources, not a vague placeholder.
            if brief.required_links.is_empty() {
                let mut seen = std::collections::BTreeSet::new();
                for support in &brief.verified_support {
                    let url = support.source_url.trim();
                    if !url.starts_with("https://")
                        || url.contains([')', ']', '\n', '\r'])
                        || !seen.insert(url.to_string())
                    {
                        continue;
                    }
                    let label = if support.source_label.trim().is_empty() {
                        "official source"
                    } else {
                        support.source_label.trim()
                    };
                    body.push_str(&format!("- [{label}]({url})\n"));
                }
            }
        } else if block.section_role == "cta_disclaimer" {
            body.push_str("This draft is ready for human editorial review. Confirm current official requirements before publication.\n");
        } else {
            // Deterministic evidence blocks always retain exact VERIFIED
            // quotations. Localized labels add context, not new claims.
            if brief.locale_code == "ru" {
                let intro = match block.section_role.as_str() {
                    "documents" => "Документы по официальным источникам:\n",
                    "fees" => "Сведения о стоимости из источников:\n",
                    "timing" => "Сроки рассмотрения по официальным источникам:\n",
                    _ => "",
                };
                body.push_str(intro);
            }
            for support in supports {
                body.push_str("- ");
                body.push_str(support.fragment_text.trim());
                body.push('\n');
                let url = support.source_url.trim();
                if url.starts_with("https://") && !url.contains([')', ']', '\n', '\r']) {
                    let source_label = if brief.locale_code == "ru" {
                        "Официальный источник"
                    } else {
                        "Official source"
                    };
                    body.push_str(&format!("  [{source_label}]({url})\n"));
                }
                let claim_key = primitives::hash::artifact_key(
                    "claim",
                    &[page_node_key, &block.section_role, &support.support_ref],
                );
                claim_ledger.push(ClaimLedgerEntry {
                    claim_key,
                    fragment_text: support.fragment_text.clone(),
                    claim_kind: if factual_role(&block.section_role) {
                        "factual".to_string()
                    } else {
                        "editorial".to_string()
                    },
                    traceability_label: support_traceability_label(&block.section_role).to_string(),
                    support_refs: vec![support.support_ref.clone()],
                    validation_verdict: "supported".to_string(),
                    source_section_key: block.section_role.clone(),
                    editorial_proposal: None,
                });
            }
        }
        let section_key =
            primitives::hash::artifact_key("draft_section", &[page_node_key, &block.section_role]);
        markdown.push_str("## ");
        markdown.push_str(&heading);
        markdown.push_str("\n\n");
        markdown.push_str(&body);
        markdown.push('\n');
        sections.push(SeoDraftSectionState {
            section_key: section_key.clone(),
            section_role: block.section_role.clone(),
            heading: heading.clone(),
            body_markdown: body.clone(),
            required: block.required,
            traceability_label: support_traceability_label(&block.section_role).to_string(),
            support_refs: claim_ledger
                .iter()
                .filter(|claim| claim.source_section_key == block.section_role)
                .flat_map(|claim| claim.support_refs.clone())
                .collect(),
            template_key: brief
                .section_templates
                .iter()
                .find(|template| template.section_role == block.section_role)
                .map(|template| template.template_key.clone())
                .unwrap_or_default(),
        });
        content_blocks.push(RenderedContentBlock {
            block_key: primitives::hash::artifact_key(
                "content_block",
                &[page_node_key, &block.section_role, "llm"],
            ),
            block_type: block.block_type.clone(),
            section_role: block.section_role.clone(),
            heading,
            markdown: body,
            support_refs: claim_ledger
                .iter()
                .filter(|claim| claim.source_section_key == block.section_role)
                .flat_map(|claim| claim.support_refs.clone())
                .collect(),
            traceability_label: support_traceability_label(&block.section_role).to_string(),
            required: block.required,
        });
    }
    let (faq_json, schema_markup_json) =
        crate::operation_owner_schema_json::encode_legacy_editorial_markup(
            &brief.verified_support,
            headline,
        );
    Ok(LlmDraftCandidate {
        candidate_key: primitives::hash::artifact_key(
            "llm_draft_candidate",
            &[&request.request_key, provider_key, model_key],
        ),
        request_key: request.request_key.clone(),
        provider_key: provider_key.to_string(),
        model_key: model_key.to_string(),
        prompt_version: if request.prompt_version.trim().is_empty() {
            DETERMINISTIC_PROMPT_VERSION.to_string()
        } else {
            request.prompt_version.clone()
        },
        body_markdown: markdown,
        sections,
        claim_ledger,
        content_blocks,
        faq_json,
        schema_markup_json,
        status: "ready".to_string(),
        seo_title: String::new(),
        seo_meta_description: String::new(),
    })
}

/// Direct typed response adapter; the same overlay and metadata policy as
/// provider JSON, without serializing an already decoded response to JSON.
pub fn candidate_from_typed_manual_response(
    input: &EditorialDraftGenerateInputPayload,
    model_key: &str,
    response: &TypedEditorialResponse,
) -> Result<LlmDraftCandidate, DomainError> {
    candidate_from_typed_provider_response(input, "chat_manual", model_key, response)
}

/// The same strict candidate renderer for both admitted native effects.
/// Provider/model are explicit owner identities, not response-supplied data.
pub fn candidate_from_typed_provider_response(
    input: &EditorialDraftGenerateInputPayload,
    provider_key: &str,
    model_key: &str,
    response: &TypedEditorialResponse,
) -> Result<LlmDraftCandidate, DomainError> {
    let request = input
        .request
        .as_ref()
        .filter(|request| request.output_contract == "llm_draft_candidate@2")
        .ok_or_else(|| DomainError::ValidationFailure {
            message: "typed claims require explicit editorial contract v2".to_string(),
        })?;
    if response.claims.is_empty() || response.claims.values().any(Vec::is_empty) {
        return Err(DomainError::ValidationFailure {
            message: "typed claims must cover non-empty factual sections".to_string(),
        });
    }
    let generated = GeneratedSections {
        sections: BTreeMap::new(),
        seo_title: validated_metadata_field("title", &response.metadata.title)?,
        seo_meta_description: validated_metadata_field(
            "description",
            &response.metadata.description,
        )?,
        claims: Some(response.claims.clone()),
    };
    let candidate = build_deterministic_candidate(input, provider_key, model_key)?;
    overlay_typed_claims(candidate, request, generated)
}

/// Bridge a typed native ED-02 manual response to the existing renderer.
/// It does not read a task or authorize submission. The eventual owner must
/// load the exact task from its admitted transaction before calling this.
pub fn render_native_manual_draft(
    stored_input: &EditorialDraftGenerateInputPayload,
    model_key: &str,
    response: &crate::editorial_effect_contracts::ManualEditorialResponseV1,
) -> Result<crate::owner_pure_operations::EditorialDraftInputV1, DomainError> {
    let response = TypedEditorialResponse {
        metadata: EditorialMetadata {
            title: response.title.clone(),
            description: response.description.clone(),
        },
        claims: response
            .claims
            .iter()
            .map(|(role, claims)| {
                let claims = claims
                    .iter()
                    .map(|claim| GeneratedEditorialClaim {
                        support_ref: claim.support_ref.clone(),
                        text: claim.text.clone(),
                        question: claim.question.clone(),
                        evidence_spans: claim.evidence_spans.clone(),
                    })
                    .collect();
                (role.clone(), claims)
            })
            .collect(),
    };
    let candidate = candidate_from_typed_manual_response(stored_input, model_key, &response)?;
    crate::editorial_wire::native_draft_from_candidate(
        stored_input,
        &candidate,
        "chat_manual",
        model_key,
    )
    .map_err(|error| DomainError::ValidationFailure {
        message: error.to_string(),
    })
}

pub fn overlay_typed_claims(
    mut candidate: LlmDraftCandidate,
    request: &LlmDraftRequest,
    mut generated: GeneratedSections,
) -> Result<LlmDraftCandidate, DomainError> {
    use crate::editorial_wire::{claim_view, support_views};
    use contracts::generated::alegria::temporal::v1::EditorialClaimProposal;
    use editorial_domain::editorial::{
        editorial_cta, render_editorial_claim, render_verified_source_list,
        validate_editorial_claim,
    };
    use std::collections::BTreeSet;

    let fail = |message: String| DomainError::ValidationFailure { message };
    let brief = request
        .editorial_brief
        .as_ref()
        .ok_or_else(|| fail("missing brief".into()))?;
    let verified_support = support_views(&brief.verified_support);
    let mut claims = generated
        .claims
        .take()
        .ok_or_else(|| fail("missing claims".into()))?;
    let mut ledger = Vec::new();
    for section in &mut candidate.sections {
        let role = &section.section_role;
        if !factual_role(role) {
            section.body_markdown = match role.as_str() {
                "cta_disclaimer" => editorial_cta(&brief.locale_code).to_string(),
                "related_pages" => {
                    render_verified_source_list(&verified_support, &brief.locale_code)
                }
                _ => return Err(fail(format!("unsupported non-factual section {role}"))),
            };
            continue;
        }
        let proposed = claims
            .remove(role)
            .ok_or_else(|| fail(format!("missing factual claims for {role}")))?;
        let supports = supports_for_role(&brief.verified_support, role);
        let expected = supports
            .iter()
            .map(|s| s.support_ref.as_str())
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        let mut text = Vec::new();
        let mut refs = Vec::new();
        for item in proposed {
            if !seen.insert(item.support_ref.clone()) {
                return Err(fail(format!(
                    "duplicate editorial support reference for {role}"
                )));
            }
            let source = supports
                .iter()
                .find(|s| s.support_ref == item.support_ref)
                .ok_or_else(|| {
                    fail(format!(
                        "unknown or inapplicable support reference for {role}"
                    ))
                })?;
            let claim = ClaimLedgerEntry {
                claim_key: primitives::hash::artifact_key(
                    "claim",
                    &[&brief.page_node_key, role, &source.support_ref],
                ),
                fragment_text: source.fragment_text.clone(),
                claim_kind: "factual".to_string(),
                traceability_label: support_traceability_label(role).to_string(),
                support_refs: vec![source.support_ref.clone()],
                validation_verdict: "supported".to_string(),
                source_section_key: role.clone(),
                editorial_proposal: Some(EditorialClaimProposal {
                    text: item.text,
                    question: item.question,
                    source_url: source.source_url.clone(),
                    evidence_spans: item.evidence_spans,
                }),
            };
            validate_editorial_claim(claim_view(&claim), &verified_support).map_err(|err| {
                fail(format!(
                    "editorial claim {role} failed evidence binding: {err:?}"
                ))
            })?;
            text.push(
                render_editorial_claim(claim_view(&claim), &brief.locale_code).map_err(|err| {
                    fail(format!("editorial claim {role} failed rendering: {err:?}"))
                })?,
            );
            refs.push(source.support_ref.clone());
            ledger.push(claim);
        }
        if !matches!(role.as_str(), "overview" | "faq")
            && seen.iter().map(String::as_str).collect::<BTreeSet<_>>() != expected
        {
            return Err(fail(format!(
                "incomplete verified support coverage for {role}"
            )));
        }
        section.body_markdown = text.join("\n\n");
        section.support_refs = refs;
    }
    if !claims.is_empty() {
        return Err(fail(
            "unexpected or non-factual section in claim envelope".into(),
        ));
    }
    for block in &mut candidate.content_blocks {
        let section = candidate
            .sections
            .iter()
            .find(|s| s.section_role == block.section_role)
            .ok_or_else(|| fail("content block without section".into()))?;
        block.markdown = section.body_markdown.clone();
        block.support_refs = section.support_refs.clone();
    }
    candidate.claim_ledger = ledger;
    candidate.prompt_version = "seo_editorial_prompt@2".to_string();
    candidate.seo_title = generated.seo_title;
    candidate.seo_meta_description = generated.seo_meta_description;
    candidate.body_markdown = format!(
        "# {}\n\n{}",
        candidate.seo_title,
        candidate
            .sections
            .iter()
            .map(|s| format!("## {}\n\n{}\n", s.heading, s.body_markdown))
            .collect::<Vec<_>>()
            .join("\n")
    );
    candidate.faq_json =
        crate::operation_owner_schema_json::encode_typed_editorial_faq(&candidate.claim_ledger)?;
    candidate.schema_markup_json.clear();
    Ok(candidate)
}
