//! Independent, deterministic assessments. Neither operation performs network
//! requests or claims live, authenticated, or exhaustive accessibility evidence.
use std::{collections::BTreeSet, fmt};

pub use editorial_core::browser_quality::{BrowserObservationSourceV1, BrowserObservationV1};
use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{
    owner_content_hash, Operation, OperationContract, OperationRef, OwnerPureOperation,
};
use schemars::JsonSchema;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QualityFailureV1 {
    InvalidUrl,
    InvalidHttpStatus,
    InvalidObservation,
    ContentMismatch,
    InternalSelector,
}

impl operation_protocol::OwnerFailureSchema for QualityFailureV1 {
    const SCHEMA_ID: &'static str = "quality.audit.failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for QualityFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "quality audit: {self:?}")
    }
}

impl std::error::Error for QualityFailureV1 {}

fn web_url(value: &str) -> Result<Url, QualityFailureV1> {
    let url = Url::parse(value).map_err(|_| QualityFailureV1::InvalidUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(QualityFailureV1::InvalidUrl);
    }
    Ok(url)
}

fn selector(value: &str) -> Result<Selector, QualityFailureV1> {
    Selector::parse(value).map_err(|_| QualityFailureV1::InternalSelector)
}

fn has_text(element: ElementRef<'_>) -> bool {
    element.text().any(|text| !text.trim().is_empty())
}

fn attribute_present(element: ElementRef<'_>, name: &str) -> bool {
    element
        .value()
        .attr(name)
        .is_some_and(|value| !value.trim().is_empty())
}

fn contains_token(value: &str, token: &str) -> bool {
    value
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .any(|part| part.eq_ignore_ascii_case(token))
}

// HTML link relation types are ASCII-space-separated, not comma-separated.
fn has_link_rel(value: &str, relation: &str) -> bool {
    value
        .split_ascii_whitespace()
        .any(|token| token.eq_ignore_ascii_case(relation))
}

fn has_canonical_rel(value: &str) -> bool {
    has_link_rel(value, "canonical")
}

// A deliberately limited lexical test, not a language-subtag registry or
// a claim of search-engine support for every syntactically valid code.
fn plausible_hreflang(value: &str) -> bool {
    if value.eq_ignore_ascii_case("x-default") {
        return true;
    }
    let mut parts = value.split('-');
    let language = parts.next().unwrap_or_default();
    (2..=8).contains(&language.len())
        && language.bytes().all(|byte| byte.is_ascii_alphabetic())
        && parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

// A crawler-qualified X-Robots-Tag directive may omit whitespace after the
// colon. Report the presence of the directive, not universal crawler policy.
fn has_noindex_directive(value: &str) -> bool {
    value.split(',').any(|part| {
        contains_token(part, "noindex")
            || contains_token(part, "none")
            || part.split_once(':').is_some_and(|(agent, directives)| {
                let agent = agent.trim();
                !agent.is_empty()
                    && agent
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    && (contains_token(directives, "noindex") || contains_token(directives, "none"))
            })
    })
}

/// The assessment verifies the provided bytes/measurements, not their source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QualityEvidenceBasisV1 {
    CallerSupplied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TechnicalAuditInputV1 {
    pub url: String,
    pub html: String,
    pub content_hash: String,
    /// Exact caller-supplied response status, if actually observed.
    pub http_status: Option<u16>,
    /// Raw X-Robots-Tag field values, or None if headers were not observed.
    pub x_robots_tag: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TechnicalIssueV1 {
    HttpStatusUnverified,
    HttpNonSuccess,
    RobotsHeadersUnverified,
    MetaNoindex,
    HeaderNoindexDirective,
    MissingTitle,
    MultipleTitles,
    MissingDescription,
    MultipleDescriptions,
    MissingCanonical,
    MultipleCanonicals,
    InvalidCanonical,
    CanonicalDiffers,
    MissingLanguage,
    InvalidHreflangLanguage,
    HreflangWithoutAlternateRelation,
    DuplicateHreflangLanguage,
    InvalidHreflangTarget,
    RelativeHreflangTarget,
    MissingHreflangSelfReference,
    MissingH1,
    MultipleH1,
    MissingViewport,
    EmptyLinkTarget,
    InvalidHttpLinkTarget,
    MissingImageAltAttribute,
}

/// An actual HTML declaration, not a fetched or verified alternate page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HreflangDeclarationV2 {
    pub language: String,
    pub href: Option<String>,
    pub resolved_url: Option<String>,
    pub alternate_relation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TechnicalAssessmentV2 {
    pub evidence_basis: QualityEvidenceBasisV1,
    pub url: String,
    pub content_hash: String,
    pub http_status: Option<u16>,
    pub canonical_url: Option<String>,
    pub hreflang_declarations: Vec<HreflangDeclarationV2>,
    pub title_count: usize,
    pub description_count: usize,
    pub h1_count: usize,
    pub link_count: usize,
    pub image_count: usize,
    pub images_missing_alt: usize,
    pub issues: Vec<TechnicalIssueV1>,
}

pub struct AuditTechnicalQuality;

impl Operation for AuditTechnicalQuality {
    type Input = TechnicalAuditInputV1;
    type Output = TechnicalAssessmentV2;
    type Failure = QualityFailureV1;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "quality.technical.audit",
            "quality.technical.audit_input",
            "quality.technical.assessment",
        );
        contract.reference = OperationRef {
            id: "quality.technical.audit".into(),
            revision: 2,
        };
        for output in contract.outputs.values_mut() {
            output.revision = 2;
        }
        contract
    }
}

impl OwnerPureOperation for AuditTechnicalQuality {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use TechnicalIssueV1 as Issue;

        let mut page_url = web_url(&input.url)?;
        page_url.set_fragment(None);
        if owner_content_hash(input.html.as_bytes()) != input.content_hash {
            return Err(QualityFailureV1::ContentMismatch);
        }
        let mut issues = Vec::new();
        match input.http_status {
            None => issues.push(Issue::HttpStatusUnverified),
            Some(status) if !(100..=599).contains(&status) => {
                return Err(QualityFailureV1::InvalidHttpStatus);
            }
            Some(status) if !(200..300).contains(&status) => {
                issues.push(Issue::HttpNonSuccess);
            }
            _ => (),
        }
        match &input.x_robots_tag {
            None => issues.push(Issue::RobotsHeadersUnverified),
            Some(values) if values.iter().any(|value| has_noindex_directive(value)) => {
                // Reports a directive present, not crawler-specific precedence.
                issues.push(Issue::HeaderNoindexDirective);
            }
            _ => (),
        }
        let doc = Html::parse_document(&input.html);
        let titles = doc.select(&selector("head title")?).collect::<Vec<_>>();
        let descriptions = doc
            .select(&selector("head meta[name]")?)
            .filter(|item| {
                item.value()
                    .attr("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case("description"))
            })
            .collect::<Vec<_>>();
        if !titles.iter().copied().any(has_text) {
            issues.push(Issue::MissingTitle);
        }
        if titles.len() > 1 {
            issues.push(Issue::MultipleTitles);
        }
        if !descriptions
            .iter()
            .copied()
            .any(|item| attribute_present(item, "content"))
        {
            issues.push(Issue::MissingDescription);
        }
        if descriptions.len() > 1 {
            issues.push(Issue::MultipleDescriptions);
        }
        let mut viewport = false;
        let mut noindex = false;
        for item in doc.select(&selector("head meta[name]")?) {
            let name = item.value().attr("name").unwrap_or_default();
            let content = item.value().attr("content").unwrap_or_default();
            if name.eq_ignore_ascii_case("viewport") && !content.trim().is_empty() {
                viewport = true;
            }
            // A Google-specific directive is evidence of a restriction for
            // that crawler, not proof that every crawler is excluded.
            if (name.eq_ignore_ascii_case("robots")
                || name.eq_ignore_ascii_case("googlebot")
                || name.eq_ignore_ascii_case("googlebot-news"))
                && (contains_token(content, "noindex") || contains_token(content, "none"))
            {
                noindex = true;
            }
        }
        if noindex {
            issues.push(Issue::MetaNoindex);
        }
        if !viewport {
            issues.push(Issue::MissingViewport);
        }
        if !doc
            .select(&selector("html")?)
            .any(|item| attribute_present(item, "lang"))
        {
            issues.push(Issue::MissingLanguage);
        }
        // HTML's first base href controls relative references. A malformed
        // or non-web base cannot be silently replaced by the document URL.
        let base_selector = selector("head base[href]")?;
        let base = match doc.select(&base_selector).next() {
            Some(element) => page_url
                .join(element.value().attr("href").unwrap_or_default())
                .ok()
                .and_then(|resolved| web_url(resolved.as_str()).ok()),
            None => Some(page_url.clone()),
        };
        let canonicals = doc
            .select(&selector("head link[rel]")?)
            .filter(|item| item.value().attr("rel").is_some_and(has_canonical_rel))
            .collect::<Vec<_>>();
        let canonical_url = if canonicals.is_empty() {
            issues.push(Issue::MissingCanonical);
            None
        } else if canonicals.len() > 1 {
            issues.push(Issue::MultipleCanonicals);
            None
        } else {
            let resolved = canonicals[0]
                .value()
                .attr("href")
                .filter(|href| !href.trim().is_empty())
                .and_then(|href| {
                    web_url(href).ok().or_else(|| {
                        base.as_ref()
                            .and_then(|base| base.join(href).ok())
                            .and_then(|url| web_url(url.as_str()).ok())
                    })
                });
            match resolved {
                Some(url) if url.fragment().is_none() => {
                    if url != page_url {
                        issues.push(Issue::CanonicalDiffers);
                    }
                    Some(url.to_string())
                }
                _ => {
                    issues.push(Issue::InvalidCanonical);
                    None
                }
            }
        };
        let mut hreflang_declarations = Vec::new();
        let mut languages = BTreeSet::new();
        let mut invalid_language = false;
        let mut invalid_relation = false;
        let mut duplicate_language = false;
        let mut invalid_target = false;
        let mut relative_target = false;
        let mut has_language = false;
        let mut has_self = false;
        for link in doc.select(&selector("head link[hreflang]")?) {
            let language = link.value().attr("hreflang").unwrap_or_default();
            let valid_language = plausible_hreflang(language);
            let alternate_relation = link
                .value()
                .attr("rel")
                .is_some_and(|rel| has_link_rel(rel, "alternate"));
            let href = link.value().attr("href");
            let absolute = href.and_then(|href| web_url(href).ok());
            let resolved = absolute.clone().or_else(|| {
                href.filter(|href| !href.trim().is_empty())
                    .and_then(|href| base.as_ref()?.join(href).ok())
                    .and_then(|url| web_url(url.as_str()).ok())
            });
            let valid_target = resolved
                .as_ref()
                .is_some_and(|url| url.fragment().is_none());
            invalid_language |= !valid_language;
            invalid_relation |= !alternate_relation;
            invalid_target |= !valid_target;
            relative_target |= absolute.is_none() && valid_target;
            if alternate_relation && valid_language {
                duplicate_language |= !languages.insert(language.to_ascii_lowercase());
                if !language.eq_ignore_ascii_case("x-default") {
                    has_language = true;
                    has_self |= absolute
                        .as_ref()
                        .is_some_and(|url| url == &page_url && valid_target);
                }
            }
            hreflang_declarations.push(HreflangDeclarationV2 {
                language: language.to_owned(),
                href: href.map(str::to_owned),
                resolved_url: resolved.map(|url| url.to_string()),
                alternate_relation,
            });
        }
        for (present, issue) in [
            (invalid_language, Issue::InvalidHreflangLanguage),
            (invalid_relation, Issue::HreflangWithoutAlternateRelation),
            (duplicate_language, Issue::DuplicateHreflangLanguage),
            (invalid_target, Issue::InvalidHreflangTarget),
            (relative_target, Issue::RelativeHreflangTarget),
            (
                has_language && !has_self,
                Issue::MissingHreflangSelfReference,
            ),
        ] {
            if present {
                issues.push(issue);
            }
        }
        let headings = doc.select(&selector("h1")?).collect::<Vec<_>>();
        if !headings.iter().copied().any(has_text) {
            issues.push(Issue::MissingH1);
        }
        if headings.len() > 1 {
            issues.push(Issue::MultipleH1);
        }
        let mut link_count = 0;
        let mut empty = false;
        let mut invalid = false;
        for link in doc.select(&selector("a[href], area[href]")?) {
            link_count += 1;
            let href = link.value().attr("href").unwrap_or_default().trim();
            if href.is_empty() {
                empty = true;
                continue;
            }
            // Non-HTTP link schemes are not interpreted as broken web links.
            let absolute = Url::parse(href).ok();
            if absolute
                .as_ref()
                .is_some_and(|url| !matches!(url.scheme(), "http" | "https"))
            {
                continue;
            }
            if web_url(href).is_err()
                && base
                    .as_ref()
                    .and_then(|base| base.join(href).ok())
                    .and_then(|url| web_url(url.as_str()).ok())
                    .is_none()
            {
                invalid = true;
            }
        }
        if empty {
            issues.push(Issue::EmptyLinkTarget);
        }
        if invalid {
            issues.push(Issue::InvalidHttpLinkTarget);
        }
        let mut image_count = 0;
        let mut images_missing_alt = 0;
        for image in doc.select(&selector("img")?) {
            image_count += 1;
            // An empty alt can be intentional for a decorative image.
            if image.value().attr("alt").is_none() {
                images_missing_alt += 1;
            }
        }
        if images_missing_alt > 0 {
            issues.push(Issue::MissingImageAltAttribute);
        }
        Ok(TechnicalAssessmentV2 {
            evidence_basis: QualityEvidenceBasisV1::CallerSupplied,
            url: page_url.to_string(),
            content_hash: input.content_hash.clone(),
            http_status: input.http_status,
            canonical_url,
            hreflang_declarations,
            title_count: titles.len(),
            description_count: descriptions.len(),
            h1_count: headings.len(),
            link_count,
            image_count,
            images_missing_alt,
            issues,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserAuditInputV1 {
    pub observation: BrowserObservationV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BrowserIssueV1 {
    HttpStatusUnmeasured,
    HttpNonSuccess,
    LayoutUnmeasured,
    HorizontalOverflow,
    TimingUnmeasured,
    MediatedRenderOnly,
    LargestContentfulPaintUnmeasured,
    CumulativeLayoutShiftUnmeasured,
    ConsoleUnmeasured,
    ConsoleErrors,
    NetworkUnmeasured,
    RequestFailures,
    StaticResourcesIncomplete,
    DynamicResourcesIncomplete,
    ImageAltUnmeasured,
    ImagesMissingAlt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserAssessmentV1 {
    pub evidence_basis: QualityEvidenceBasisV1,
    pub observation: BrowserObservationV1,
    pub horizontal_overflow_css_px: Option<u32>,
    pub issues: Vec<BrowserIssueV1>,
}

pub struct AuditBrowserQuality;

impl Operation for AuditBrowserQuality {
    type Input = BrowserAuditInputV1;
    type Output = BrowserAssessmentV1;
    type Failure = QualityFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "quality.browser.audit",
            "quality.browser.audit_input",
            "quality.browser.assessment",
        )
    }
}

impl OwnerPureOperation for AuditBrowserQuality {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use BrowserIssueV1 as Issue;

        let observation = &input.observation;
        web_url(&observation.url)?;
        if let BrowserObservationSourceV1::OfflineSnapshot { content_hash } = &observation.source {
            if content_hash.len() != 64
                || !content_hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || observation.http_status.is_some()
                || observation.console_error_count.is_some()
                || (observation.cumulative_layout_shift_millionths.is_some()
                    && observation.largest_contentful_paint_ms.is_none())
            {
                return Err(QualityFailureV1::InvalidObservation);
            }
        }
        if let BrowserObservationSourceV1::LiveStaticPage {
            content_hash,
            requested_url,
            ..
        } = &observation.source
        {
            web_url(requested_url)?;
            if content_hash.len() != 64
                || !content_hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || observation.http_status.is_none()
                || observation.console_error_count.is_some()
                || (observation.cumulative_layout_shift_millionths.is_some()
                    && observation.largest_contentful_paint_ms.is_none())
            {
                return Err(QualityFailureV1::InvalidObservation);
            }
        }
        let dynamic_hash = match &observation.source {
            BrowserObservationSourceV1::OfflineDynamicSnapshot { content_hash } => {
                if observation.http_status.is_some() {
                    return Err(QualityFailureV1::InvalidObservation);
                }
                Some(content_hash)
            }
            BrowserObservationSourceV1::LiveDynamicPage {
                content_hash,
                requested_url,
                ..
            } => {
                web_url(requested_url)?;
                if observation.http_status.is_none() {
                    return Err(QualityFailureV1::InvalidObservation);
                }
                Some(content_hash)
            }
            _ => None,
        };
        if let Some(hash) = dynamic_hash {
            if hash.len() != 64
                || !hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || observation.console_error_count.is_none()
                || observation.request_failure_count.is_none()
                || (observation.cumulative_layout_shift_millionths.is_some()
                    && observation.largest_contentful_paint_ms.is_none())
            {
                return Err(QualityFailureV1::InvalidObservation);
            }
        }
        if observation.viewport_width_css_px == 0
            || observation.viewport_height_css_px == 0
            || observation.document_client_width_css_px == Some(0)
            || matches!((observation.dom_content_loaded_ms, observation.load_event_ms),
                (Some(dom), Some(load)) if load < dom)
        {
            return Err(QualityFailureV1::InvalidObservation);
        }
        let mut issues = Vec::new();
        if matches!(
            &observation.source,
            BrowserObservationSourceV1::OfflineSnapshot { .. }
                | BrowserObservationSourceV1::LiveStaticPage { .. }
                | BrowserObservationSourceV1::OfflineDynamicSnapshot { .. }
                | BrowserObservationSourceV1::LiveDynamicPage { .. }
        ) {
            issues.push(Issue::MediatedRenderOnly);
        }
        if let BrowserObservationSourceV1::LiveStaticPage {
            blocked_resources,
            redirected_resources_not_rendered,
            failed_resources,
            ..
        } = &observation.source
        {
            if *blocked_resources > 0
                || *redirected_resources_not_rendered > 0
                || *failed_resources > 0
            {
                issues.push(Issue::StaticResourcesIncomplete);
            }
        }
        if let BrowserObservationSourceV1::LiveDynamicPage {
            blocked_resources,
            redirected_resources_not_rendered,
            failed_resources,
            ..
        } = &observation.source
        {
            if *blocked_resources > 0
                || *redirected_resources_not_rendered > 0
                || *failed_resources > 0
            {
                issues.push(Issue::DynamicResourcesIncomplete);
            }
        }
        match observation.http_status {
            None => issues.push(Issue::HttpStatusUnmeasured),
            Some(status) if !(100..=599).contains(&status) => {
                return Err(QualityFailureV1::InvalidHttpStatus);
            }
            Some(status) if !(200..300).contains(&status) => issues.push(Issue::HttpNonSuccess),
            _ => (),
        }
        let overflow = match (
            observation.document_scroll_width_css_px,
            observation.document_client_width_css_px,
        ) {
            (Some(scroll), Some(client)) => {
                if scroll < client {
                    return Err(QualityFailureV1::InvalidObservation);
                }
                let difference = scroll - client;
                if difference > 0 {
                    issues.push(Issue::HorizontalOverflow);
                }
                Some(difference)
            }
            _ => {
                issues.push(Issue::LayoutUnmeasured);
                None
            }
        };
        if observation.dom_content_loaded_ms.is_none() || observation.load_event_ms.is_none() {
            issues.push(Issue::TimingUnmeasured);
        }
        if observation.largest_contentful_paint_ms.is_none() {
            issues.push(Issue::LargestContentfulPaintUnmeasured);
        }
        if observation.cumulative_layout_shift_millionths.is_none() {
            issues.push(Issue::CumulativeLayoutShiftUnmeasured);
        }
        for (metric, missing, observed) in [
            (
                observation.console_error_count,
                Issue::ConsoleUnmeasured,
                Issue::ConsoleErrors,
            ),
            (
                observation.request_failure_count,
                Issue::NetworkUnmeasured,
                Issue::RequestFailures,
            ),
            (
                observation.images_missing_alt,
                Issue::ImageAltUnmeasured,
                Issue::ImagesMissingAlt,
            ),
        ] {
            match metric {
                None => issues.push(missing),
                Some(count) if count > 0 => issues.push(observed),
                _ => (),
            }
        }
        Ok(BrowserAssessmentV1 {
            evidence_basis: QualityEvidenceBasisV1::CallerSupplied,
            observation: observation.clone(),
            horizontal_overflow_css_px: overflow,
            issues,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technical_audit_parses_structure_and_does_not_invent_http_evidence() {
        let html = r#"<!doctype html><html lang="en"><head><title>Example</title><meta name="description" content="Description"><link rel="canonical" href="/guide"><meta name="viewport" content="width=device-width"><meta name="robots" content="noindex"></head><body><h1>Heading</h1><a href="/next">Next</a><img src="logo.png"><img alt="" src="decoration.png"></body></html>"#;
        let input = TechnicalAuditInputV1 {
            url: "https://example.test/guide".into(),
            html: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
            http_status: None,
            x_robots_tag: None,
        };
        let result = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert_eq!(
            result.canonical_url.as_deref(),
            Some("https://example.test/guide")
        );
        assert_eq!(result.images_missing_alt, 1);
        assert!(result
            .issues
            .contains(&TechnicalIssueV1::HttpStatusUnverified));
        assert!(result.issues.contains(&TechnicalIssueV1::MetaNoindex));
        assert!(!result.issues.contains(&TechnicalIssueV1::MissingTitle));
        let mut forged = input;
        forged.html.push('!');
        assert_eq!(
            AuditTechnicalQuality::evaluate(&forged),
            Err(QualityFailureV1::ContentMismatch)
        );
    }

    #[test]
    fn technical_audit_reports_crawler_qualified_indexing_restrictions() {
        let html = r#"<html><head><meta name="GoogleBot" content="NOINDEX, follow"></head></html>"#;
        let mut input = TechnicalAuditInputV1 {
            url: "https://example.test/".into(),
            html: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
            http_status: Some(200),
            x_robots_tag: Some(vec!["otherbot: nofollow, googlebot:NOINDEX".into()]),
        };
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert!(report.issues.contains(&TechnicalIssueV1::MetaNoindex));
        assert!(report
            .issues
            .contains(&TechnicalIssueV1::HeaderNoindexDirective));
        input.x_robots_tag = Some(vec!["googlebot:none".into()]);
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert!(report
            .issues
            .contains(&TechnicalIssueV1::HeaderNoindexDirective));
        input.x_robots_tag = Some(vec!["googlebot:noindexing, nofollow".into()]);
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert!(!report
            .issues
            .contains(&TechnicalIssueV1::HeaderNoindexDirective));
        assert!(!report
            .issues
            .contains(&TechnicalIssueV1::RobotsHeadersUnverified));
    }

    #[test]
    fn canonical_rel_uses_html_space_separated_tokens_not_robots_commas() {
        let html = r#"<html><head><link rel="alternate,canonical" href="/wrong"><link rel="alternate CANONICAL" href="/guide"></head></html>"#;
        let mut input = TechnicalAuditInputV1 {
            url: "https://example.test/guide".into(),
            html: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
            http_status: Some(200),
            x_robots_tag: Some(vec![]),
        };
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert_eq!(
            report.canonical_url.as_deref(),
            Some("https://example.test/guide")
        );
        assert!(!report
            .issues
            .contains(&TechnicalIssueV1::MultipleCanonicals));

        input.html =
            r#"<html><head><link rel="alternate,canonical" href="/wrong"></head></html>"#.into();
        input.content_hash = owner_content_hash(input.html.as_bytes());
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert_eq!(report.canonical_url, None);
        assert!(report.issues.contains(&TechnicalIssueV1::MissingCanonical));
    }

    #[test]
    fn multilingual_declarations_report_exact_targets_and_local_defects() {
        let html = r#"<html><head>
            <link rel="alternate" hreflang="en-US" href="https://example.test/guide">
            <link rel="alternate" hreflang="pl" href="https://example.test/pl/">
            <link rel="alternate" hreflang="x-default" href="https://example.test/">
            </head></html>"#;
        let mut input = TechnicalAuditInputV1 {
            url: "https://example.test/guide".into(),
            html: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
            http_status: None,
            x_robots_tag: None,
        };
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        assert_eq!(report.hreflang_declarations.len(), 3);
        assert_eq!(
            report.hreflang_declarations[1].resolved_url.as_deref(),
            Some("https://example.test/pl/")
        );
        assert!(!report
            .issues
            .contains(&TechnicalIssueV1::MissingHreflangSelfReference));

        input.html = r#"<html><head>
            <link rel="alternate" hreflang="pl" href="/pl/">
            <link rel="alternate" hreflang="PL" href="https://example.test/other">
            <link rel="alternate" hreflang="en_US" href="https://example.test/en#part">
            <link rel="canonical" hreflang="fr" href="https://example.test/guide">
            </head></html>"#
            .into();
        input.content_hash = owner_content_hash(input.html.as_bytes());
        let report = AuditTechnicalQuality::evaluate(&input).unwrap();
        for issue in [
            TechnicalIssueV1::InvalidHreflangLanguage,
            TechnicalIssueV1::HreflangWithoutAlternateRelation,
            TechnicalIssueV1::DuplicateHreflangLanguage,
            TechnicalIssueV1::InvalidHreflangTarget,
            TechnicalIssueV1::RelativeHreflangTarget,
            TechnicalIssueV1::MissingHreflangSelfReference,
        ] {
            assert!(report.issues.contains(&issue), "{issue:?}");
        }
        assert_eq!(
            report.hreflang_declarations[0].resolved_url.as_deref(),
            Some("https://example.test/pl/")
        );
    }

    #[test]
    fn mediated_render_timing_is_not_live_navigation_evidence() {
        let mut input = BrowserAuditInputV1 {
            observation: BrowserObservationV1 {
                source: BrowserObservationSourceV1::OfflineSnapshot {
                    content_hash: "a".repeat(64),
                },
                url: "https://example.test/".into(),
                viewport_width_css_px: 360,
                viewport_height_css_px: 800,
                document_scroll_width_css_px: Some(360),
                document_client_width_css_px: Some(360),
                http_status: None,
                dom_content_loaded_ms: Some(12),
                load_event_ms: Some(24),
                largest_contentful_paint_ms: None,
                cumulative_layout_shift_millionths: None,
                console_error_count: None,
                request_failure_count: None,
                images_missing_alt: Some(0),
            },
        };
        let report = AuditBrowserQuality::evaluate(&input).unwrap();
        assert!(report.issues.contains(&BrowserIssueV1::MediatedRenderOnly));
        assert!(!report.issues.contains(&BrowserIssueV1::TimingUnmeasured));
        assert!(report
            .issues
            .contains(&BrowserIssueV1::LargestContentfulPaintUnmeasured));
        input.observation.source = BrowserObservationSourceV1::LiveStaticPage {
            requested_url: "https://example.test/".into(),
            content_hash: "b".repeat(64),
            validated_redirects: 0,
            loaded_resources: 1,
            blocked_resources: 0,
            redirected_resources_not_rendered: 0,
            failed_resources: 0,
        };
        input.observation.http_status = Some(200);
        let report = AuditBrowserQuality::evaluate(&input).unwrap();
        assert!(report.issues.contains(&BrowserIssueV1::MediatedRenderOnly));
        assert!(!report.issues.contains(&BrowserIssueV1::TimingUnmeasured));
        input.observation.load_event_ms = Some(1);
        assert_eq!(
            AuditBrowserQuality::evaluate(&input),
            Err(QualityFailureV1::InvalidObservation)
        );
        input.observation.load_event_ms = Some(24);
        input.observation.largest_contentful_paint_ms = Some(10);
        input.observation.cumulative_layout_shift_millionths = Some(0);
        input.observation.request_failure_count = Some(2);
        let report = AuditBrowserQuality::evaluate(&input).unwrap();
        assert!(report.issues.contains(&BrowserIssueV1::MediatedRenderOnly));
        assert!(report.issues.contains(&BrowserIssueV1::ConsoleUnmeasured));
        assert!(report.issues.contains(&BrowserIssueV1::RequestFailures));
        assert!(!report
            .issues
            .contains(&BrowserIssueV1::LargestContentfulPaintUnmeasured));
        input.observation.console_error_count = Some(0);
        assert_eq!(
            AuditBrowserQuality::evaluate(&input),
            Err(QualityFailureV1::InvalidObservation)
        );
    }

    #[test]
    fn dynamic_audit_requires_real_error_observation_and_keeps_mediated_scope() {
        let mut input = BrowserAuditInputV1 {
            observation: BrowserObservationV1 {
                source: BrowserObservationSourceV1::OfflineDynamicSnapshot {
                    content_hash: "a".repeat(64),
                },
                url: "https://example.test/".into(),
                viewport_width_css_px: 360,
                viewport_height_css_px: 800,
                document_scroll_width_css_px: Some(360),
                document_client_width_css_px: Some(360),
                http_status: None,
                dom_content_loaded_ms: Some(12),
                load_event_ms: Some(24),
                largest_contentful_paint_ms: None,
                cumulative_layout_shift_millionths: None,
                console_error_count: Some(1),
                request_failure_count: Some(0),
                images_missing_alt: Some(0),
            },
        };
        let report = AuditBrowserQuality::evaluate(&input).unwrap();
        assert!(report.issues.contains(&BrowserIssueV1::MediatedRenderOnly));
        assert!(report.issues.contains(&BrowserIssueV1::ConsoleErrors));
        input.observation.console_error_count = None;
        assert_eq!(
            AuditBrowserQuality::evaluate(&input),
            Err(QualityFailureV1::InvalidObservation)
        );
    }

    #[test]
    fn browser_audit_distinguishes_unmeasured_from_zero() {
        let mut input = BrowserAuditInputV1 {
            observation: BrowserObservationV1 {
                source: BrowserObservationSourceV1::CallerSupplied,
                url: "https://example.test/".into(),
                viewport_width_css_px: 360,
                viewport_height_css_px: 800,
                document_scroll_width_css_px: Some(400),
                document_client_width_css_px: Some(360),
                http_status: Some(200),
                dom_content_loaded_ms: Some(100),
                load_event_ms: Some(200),
                largest_contentful_paint_ms: None,
                cumulative_layout_shift_millionths: None,
                console_error_count: Some(0),
                request_failure_count: Some(2),
                images_missing_alt: None,
            },
        };
        let result = AuditBrowserQuality::evaluate(&input).unwrap();
        assert_eq!(result.horizontal_overflow_css_px, Some(40));
        assert!(result.issues.contains(&BrowserIssueV1::RequestFailures));
        assert!(result.issues.contains(&BrowserIssueV1::ImageAltUnmeasured));
        assert!(!result.issues.contains(&BrowserIssueV1::ConsoleErrors));
        input.observation.load_event_ms = Some(50);
        assert_eq!(
            AuditBrowserQuality::evaluate(&input),
            Err(QualityFailureV1::InvalidObservation)
        );
    }
}
