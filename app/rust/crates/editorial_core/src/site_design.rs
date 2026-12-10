//! Canonical authored site design, independent of persistence and rendering.
//! A structurally valid design is not evidence of a rendered page or asset rights.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{cms_content::ContentBlockBodyV1, design_spec::RgbV1};

const MAX_TOKENS: usize = 64;
const MAX_TEMPLATES: usize = 32;
const MAX_BREAKPOINTS: usize = 8;

fn key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SystemFontV2 {
    SansSerif,
    Serif,
    Monospace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignFontV2 {
    System {
        family: SystemFontV2,
    },
    /// Exact private font identity. Storage, format and usage rights are
    /// checked by the installed media owner, never by the pure validator.
    Asset {
        storage_key: String,
        content_hash: String,
        family: SystemFontV2,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TypographyV2 {
    pub font: String,
    pub size_px: u16,
    pub weight: u16,
    pub line_height_percent: u16,
    pub foreground: String,
    pub background: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ContentComponentV2 {
    Heading,
    Text,
    List,
    Table,
    Media,
    Cards,
    Faq,
    Quote,
    Chart,
    CallToAction,
}

impl ContentComponentV2 {
    pub const ALL: [Self; 10] = [
        Self::Heading,
        Self::Text,
        Self::List,
        Self::Table,
        Self::Media,
        Self::Cards,
        Self::Faq,
        Self::Quote,
        Self::Chart,
        Self::CallToAction,
    ];

    pub fn for_block(body: &ContentBlockBodyV1) -> Self {
        match body {
            ContentBlockBodyV1::Heading { .. } => Self::Heading,
            ContentBlockBodyV1::Text { .. } => Self::Text,
            ContentBlockBodyV1::List { .. } => Self::List,
            ContentBlockBodyV1::Table { .. } => Self::Table,
            ContentBlockBodyV1::Media { .. } => Self::Media,
            ContentBlockBodyV1::Cards { .. } => Self::Cards,
            ContentBlockBodyV1::Faq { .. } => Self::Faq,
            ContentBlockBodyV1::Quote { .. } => Self::Quote,
            ContentBlockBodyV1::Chart { .. } => Self::Chart,
            ContentBlockBodyV1::CallToAction { .. } => Self::CallToAction,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComponentWidthV2 {
    Full,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextAlignmentV2 {
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComponentStyleV2 {
    pub typography: String,
    pub padding: String,
    pub gap: String,
    pub radius: String,
    pub width: ComponentWidthV2,
    pub alignment: TextAlignmentV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResponsiveGridV2 {
    pub key: String,
    pub min_width_px: u16,
    pub columns: u8,
    pub max_content_width_px: u16,
    pub gutter: String,
    pub gap: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageTemplateV2 {
    pub body_typography: String,
    pub header: bool,
    pub navigation: bool,
    pub footer: bool,
    /// Explicit overrides of the site-wide block presentation.
    pub components: BTreeMap<ContentComponentV2, ComponentStyleV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignV2 {
    pub colors: BTreeMap<String, RgbV1>,
    pub fonts: BTreeMap<String, DesignFontV2>,
    pub spacing_px: BTreeMap<String, u16>,
    pub radius_px: BTreeMap<String, u16>,
    pub typography: BTreeMap<String, TypographyV2>,
    pub grid: Vec<ResponsiveGridV2>,
    /// Complete explicit design of all canonical authored CMS block kinds.
    pub components: BTreeMap<ContentComponentV2, ComponentStyleV2>,
    pub templates: BTreeMap<String, PageTemplateV2>,
    pub default_template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DesignIssueCodeV2 {
    CollectionLimit,
    InvalidKey,
    InvalidFontAsset,
    InvalidTokenValue,
    UnknownToken,
    InvalidTypography,
    InsufficientContrast,
    InvalidGrid,
    MissingComponent,
    UnknownTemplate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignIssueV2 {
    pub code: DesignIssueCodeV2,
    /// Identifies an authored design field, never an internal storage path.
    pub field: String,
}

impl std::fmt::Display for DesignIssueV2 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "site design {:?}: {}", self.code, self.field)
    }
}

impl std::error::Error for DesignIssueV2 {}

type Checked = Result<(), DesignIssueV2>;

fn issue(code: DesignIssueCodeV2, field: &str) -> DesignIssueV2 {
    DesignIssueV2 {
        code,
        field: field.into(),
    }
}

fn tokens<T>(values: &BTreeMap<String, T>, field: &str, limit: usize) -> Checked {
    if values.is_empty() || values.len() > limit {
        return Err(issue(DesignIssueCodeV2::CollectionLimit, field));
    }
    if values.keys().any(|name| !key(name)) {
        return Err(issue(DesignIssueCodeV2::InvalidKey, field));
    }
    Ok(())
}

impl SiteDesignV2 {
    fn component(&self, value: &ComponentStyleV2, field: &str) -> Checked {
        if !self.typography.contains_key(&value.typography)
            || !self.spacing_px.contains_key(&value.padding)
            || !self.spacing_px.contains_key(&value.gap)
            || !self.radius_px.contains_key(&value.radius)
        {
            return Err(issue(DesignIssueCodeV2::UnknownToken, field));
        }
        Ok(())
    }

    /// Validate the complete authored snapshot, without CSS execution,
    /// network I/O, storage calls or claims of rendered accessibility.
    pub fn validate(&self) -> Checked {
        use DesignIssueCodeV2 as Code;

        tokens(&self.colors, "colors", MAX_TOKENS)?;
        tokens(&self.fonts, "fonts", MAX_TOKENS)?;
        tokens(&self.spacing_px, "spacing_px", MAX_TOKENS)?;
        tokens(&self.radius_px, "radius_px", MAX_TOKENS)?;
        tokens(&self.typography, "typography", MAX_TOKENS)?;
        tokens(&self.templates, "templates", MAX_TEMPLATES)?;
        if self.spacing_px.values().any(|value| *value > 256)
            || self.radius_px.values().any(|value| *value > 256)
        {
            return Err(issue(Code::InvalidTokenValue, "spacing_or_radius"));
        }
        for (name, font) in &self.fonts {
            if let DesignFontV2::Asset {
                storage_key,
                content_hash,
                ..
            } = font
            {
                if storage_key.is_empty()
                    || storage_key.len() > 512
                    || storage_key.chars().any(char::is_control)
                    || !hash(content_hash)
                {
                    return Err(issue(Code::InvalidFontAsset, &format!("fonts.{name}")));
                }
            }
        }
        for (name, style) in &self.typography {
            let field = format!("typography.{name}");
            let foreground = self
                .colors
                .get(&style.foreground)
                .ok_or_else(|| issue(Code::UnknownToken, &field))?;
            let background = self
                .colors
                .get(&style.background)
                .ok_or_else(|| issue(Code::UnknownToken, &field))?;
            if !self.fonts.contains_key(&style.font) {
                return Err(issue(Code::UnknownToken, &field));
            }
            if !(10..=144).contains(&style.size_px)
                || !(1..=1000).contains(&style.weight)
                || !(100..=250).contains(&style.line_height_percent)
            {
                return Err(issue(Code::InvalidTypography, &field));
            }
            let large = style.size_px >= 24 || (style.size_px >= 19 && style.weight >= 700);
            if foreground.contrast(*background) < if large { 3.0 } else { 4.5 } {
                return Err(issue(Code::InsufficientContrast, &field));
            }
        }
        if self.grid.is_empty()
            || self.grid.len() > MAX_BREAKPOINTS
            || self.grid[0].min_width_px != 0
        {
            return Err(issue(Code::InvalidGrid, "grid"));
        }
        let mut previous_width = None;
        let mut keys = BTreeSet::new();
        for grid in &self.grid {
            if !key(&grid.key)
                || !keys.insert(grid.key.as_str())
                || previous_width.is_some_and(|width| width >= grid.min_width_px)
                || grid.min_width_px > 3840
                || !(1..=12).contains(&grid.columns)
                || !(240..=3840).contains(&grid.max_content_width_px)
            {
                return Err(issue(Code::InvalidGrid, "grid"));
            }
            previous_width = Some(grid.min_width_px);
            if !self.spacing_px.contains_key(&grid.gutter)
                || !self.spacing_px.contains_key(&grid.gap)
            {
                return Err(issue(Code::UnknownToken, "grid"));
            }
        }
        for kind in ContentComponentV2::ALL {
            let component = self
                .components
                .get(&kind)
                .ok_or_else(|| issue(Code::MissingComponent, "components"))?;
            self.component(component, "components")?;
        }
        if !self.templates.contains_key(&self.default_template) {
            return Err(issue(Code::UnknownTemplate, "default_template"));
        }
        for (name, template) in &self.templates {
            let field = format!("templates.{name}");
            if !self.typography.contains_key(&template.body_typography) {
                return Err(issue(Code::UnknownToken, &field));
            }
            for component in template.components.values() {
                self.component(component, &field)?;
            }
        }
        Ok(())
    }

    /// Explicit selection of an existing named template. The caller chooses
    /// the documented site default by passing None, not by guessing a key.
    pub fn template(&self, name: Option<&str>) -> Result<&PageTemplateV2, DesignIssueV2> {
        self.templates
            .get(name.unwrap_or(&self.default_template))
            .ok_or_else(|| issue(DesignIssueCodeV2::UnknownTemplate, "template"))
    }

    pub fn component_style(
        &self,
        template: Option<&str>,
        body: &ContentBlockBodyV1,
    ) -> Result<&ComponentStyleV2, DesignIssueV2> {
        let kind = ContentComponentV2::for_block(body);
        let template = self.template(template)?;
        template
            .components
            .get(&kind)
            .or_else(|| self.components.get(&kind))
            .ok_or_else(|| issue(DesignIssueCodeV2::MissingComponent, "components"))
    }
}

/// Exact site identity and immutable design revisions. A draft design
/// revision never updates an existing public artifact or its release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignScopeV1 {
    pub tenant_id: String,
    pub site_key: String,
}

impl SiteDesignScopeV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        !self.tenant_id.is_empty()
            && self.tenant_id == tenant
            && self.tenant_id.len() <= 128
            && self.tenant_id.trim() == self.tenant_id
            && !self.tenant_id.chars().any(char::is_control)
            && (1..=64).contains(&self.site_key.len())
            && self.site_key.as_bytes()[0].is_ascii_alphanumeric()
            && self.site_key.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignCommitV1 {
    pub scope: SiteDesignScopeV1,
    /// Zero creates the first version; later writes require an exact base.
    pub expected_revision: u64,
    pub reason: String,
    pub design: SiteDesignV2,
}

pub fn design_revision_valid(revision: u64) -> bool {
    (1..=i64::MAX as u64).contains(&revision)
}

pub fn design_reason_valid(reason: &str) -> bool {
    (1..=2048).contains(&reason.len())
        && !reason.trim().is_empty()
        && !reason.chars().any(char::is_control)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignReadV1 {
    pub scope: SiteDesignScopeV1,
    /// None selects the latest authored revision, not the public revision.
    pub revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignHistoryV1 {
    pub scope: SiteDesignScopeV1,
    pub before_revision: Option<u64>,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignRevisionSummaryV1 {
    pub revision: u64,
    pub reason: String,
    pub principal: String,
    pub dispatch_key: String,
    pub input_sha256: String,
}

impl SiteDesignRevisionSummaryV1 {
    pub fn valid(&self) -> bool {
        design_revision_valid(self.revision)
            && design_reason_valid(&self.reason)
            && (1..=256).contains(&self.principal.len())
            && !self.principal.chars().any(char::is_control)
            && hash(&self.dispatch_key)
            && hash(&self.input_sha256)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignRevisionV1 {
    pub scope: SiteDesignScopeV1,
    pub summary: SiteDesignRevisionSummaryV1,
    pub design: SiteDesignV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignStateV1 {
    pub scope: SiteDesignScopeV1,
    pub latest_revision: Option<u64>,
    pub selected: Option<SiteDesignRevisionV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteDesignHistoryPageV1 {
    pub scope: SiteDesignScopeV1,
    pub entries: Vec<SiteDesignRevisionSummaryV1>,
    pub next_before_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignFailureV1 {
    AdmissionDenied,
    InvalidInput,
    Structure { issue: DesignIssueV2 },
    MediaNotAdmitted,
    RevisionConflict,
    PersistenceUnavailable,
    ReceiptInvalid,
    OutcomeUnknown,
    GovernancePending,
    WireInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl DesignFailureV1 {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::GovernancePending | Self::PersistenceUnavailable)
    }

    pub fn diagnostic_message(&self) -> String {
        let code = match self {
            Self::AdmissionDenied => "admission_denied",
            Self::InvalidInput => "invalid_input",
            Self::MediaNotAdmitted => "media_not_admitted",
            Self::RevisionConflict => "revision_conflict",
            Self::PersistenceUnavailable => "persistence_unavailable",
            Self::ReceiptInvalid => "receipt_invalid",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::GovernancePending => "governance_pending",
            Self::WireInvalid => "wire_invalid",
            Self::ResultTooLarge => "result_too_large",
            Self::OwnerNotInstalled => "owner_not_installed",
            Self::Structure { issue } => match issue.code {
                DesignIssueCodeV2::CollectionLimit => "structure.collection_limit",
                DesignIssueCodeV2::InvalidKey => "structure.invalid_key",
                DesignIssueCodeV2::InvalidFontAsset => "structure.invalid_font_asset",
                DesignIssueCodeV2::InvalidTokenValue => "structure.invalid_token_value",
                DesignIssueCodeV2::UnknownToken => "structure.unknown_token",
                DesignIssueCodeV2::InvalidTypography => "structure.invalid_typography",
                DesignIssueCodeV2::InsufficientContrast => "structure.insufficient_contrast",
                DesignIssueCodeV2::InvalidGrid => "structure.invalid_grid",
                DesignIssueCodeV2::MissingComponent => "structure.missing_component",
                DesignIssueCodeV2::UnknownTemplate => "structure.unknown_template",
            },
        };
        OwnerFailureDiagnosticV1 {
            code: format!("design.site_spec.{code}"),
            item_index: None,
        }
        .temporal_message()
    }
}

impl std::fmt::Display for DesignFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.diagnostic_message())
    }
}

impl std::error::Error for DesignFailureV1 {}

use DesignFailureV1 as Failure;

impl SiteDesignCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        let input = self;
        if !input.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !input
            .expected_revision
            .checked_add(1)
            .is_some_and(design_revision_valid)
            || !design_reason_valid(&input.reason)
        {
            return Err(Failure::InvalidInput);
        }
        input
            .design
            .validate()
            .map_err(|issue| Failure::Structure { issue })?;
        // Until media rights are independently admitted, do not persist a
        // design claiming an arbitrary private font locator.
        if input
            .design
            .fonts
            .values()
            .any(|font| matches!(font, DesignFontV2::Asset { .. }))
        {
            return Err(Failure::MediaNotAdmitted);
        }
        Ok(())
    }
}

impl SiteDesignReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if self
            .revision
            .is_some_and(|revision| !design_revision_valid(revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

impl SiteDesignHistoryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=50).contains(&self.limit)
            || self
                .before_revision
                .is_some_and(|revision| !design_revision_valid(revision))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> SiteDesignV2 {
        let text = TypographyV2 {
            font: "body".into(),
            size_px: 16,
            weight: 400,
            line_height_percent: 150,
            foreground: "ink".into(),
            background: "paper".into(),
        };
        let component = ComponentStyleV2 {
            typography: "body".into(),
            padding: "small".into(),
            gap: "small".into(),
            radius: "none".into(),
            width: ComponentWidthV2::Full,
            alignment: TextAlignmentV2::Start,
        };
        SiteDesignV2 {
            colors: BTreeMap::from([
                (
                    "ink".into(),
                    RgbV1 {
                        red: 0,
                        green: 0,
                        blue: 0,
                    },
                ),
                (
                    "paper".into(),
                    RgbV1 {
                        red: 255,
                        green: 255,
                        blue: 255,
                    },
                ),
            ]),
            fonts: BTreeMap::from([(
                "body".into(),
                DesignFontV2::System {
                    family: SystemFontV2::SansSerif,
                },
            )]),
            spacing_px: BTreeMap::from([("small".into(), 16)]),
            radius_px: BTreeMap::from([("none".into(), 0)]),
            typography: BTreeMap::from([("body".into(), text)]),
            grid: vec![
                ResponsiveGridV2 {
                    key: "base".into(),
                    min_width_px: 0,
                    columns: 1,
                    max_content_width_px: 720,
                    gutter: "small".into(),
                    gap: "small".into(),
                },
                ResponsiveGridV2 {
                    key: "wide".into(),
                    min_width_px: 960,
                    columns: 3,
                    max_content_width_px: 1280,
                    gutter: "small".into(),
                    gap: "small".into(),
                },
            ],
            components: ContentComponentV2::ALL
                .into_iter()
                .map(|kind| (kind, component.clone()))
                .collect(),
            templates: BTreeMap::from([(
                "default".into(),
                PageTemplateV2 {
                    body_typography: "body".into(),
                    header: true,
                    navigation: true,
                    footer: true,
                    components: BTreeMap::new(),
                },
            )]),
            default_template: "default".into(),
        }
    }

    #[test]
    fn exact_serialization_and_template_specific_component_selection() {
        let mut spec = fixture();
        spec.validate().unwrap();
        let body = ContentBlockBodyV1::Heading {
            level: 1,
            text: "Title".into(),
        };
        let mut component = spec.component_style(None, &body).unwrap().clone();
        component.alignment = TextAlignmentV2::Center;
        let mut landing = spec.template(None).unwrap().clone();
        landing.navigation = false;
        landing
            .components
            .insert(ContentComponentV2::Heading, component);
        spec.templates.insert("landing".into(), landing);
        spec.validate().unwrap();
        let encoded = serde_json::to_vec(&spec).unwrap();
        assert_eq!(
            serde_json::from_slice::<SiteDesignV2>(&encoded).unwrap(),
            spec
        );
        assert_eq!(
            spec.component_style(None, &body).unwrap().alignment,
            TextAlignmentV2::Start
        );
        assert_eq!(
            spec.component_style(Some("landing"), &body)
                .unwrap()
                .alignment,
            TextAlignmentV2::Center
        );
        assert!(spec.component_style(Some("unknown"), &body).is_err());
    }

    #[test]
    fn pure_validation_and_commit_share_the_same_structure_check() {
        use crate::design_spec::{DesignSpecAssessmentV2, ValidateDesignSiteSpec};
        use operation_protocol::{Operation, OwnerPureOperation};

        let mut design = fixture();
        assert_eq!(ValidateDesignSiteSpec::contract().reference.revision, 2);
        assert_eq!(
            ValidateDesignSiteSpec::evaluate(&design).unwrap(),
            DesignSpecAssessmentV2::Consistent
        );
        design.grid[1].min_width_px = 0;
        let issue = design.validate().unwrap_err();
        assert_eq!(
            ValidateDesignSiteSpec::evaluate(&design).unwrap(),
            DesignSpecAssessmentV2::NeedsRevision {
                issue: issue.clone()
            }
        );
        let commit = SiteDesignCommitV1 {
            scope: SiteDesignScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "site".into(),
            },
            expected_revision: 0,
            reason: "Create".into(),
            design,
        };
        assert_eq!(
            commit.validate("tenant"),
            Err(DesignFailureV1::Structure { issue })
        );
    }

    #[test]
    fn invalid_color_grid_and_missing_component_are_not_admitted() {
        let mut spec = fixture();
        spec.typography.get_mut("body").unwrap().foreground = "paper".into();
        assert_eq!(
            spec.validate().unwrap_err().code,
            DesignIssueCodeV2::InsufficientContrast
        );
        let mut spec = fixture();
        spec.grid[1].min_width_px = 0;
        assert_eq!(
            spec.validate().unwrap_err().code,
            DesignIssueCodeV2::InvalidGrid
        );
        let mut spec = fixture();
        spec.components.remove(&ContentComponentV2::Table);
        assert_eq!(
            spec.validate().unwrap_err().code,
            DesignIssueCodeV2::MissingComponent
        );
        let mut spec = fixture();
        spec.components
            .get_mut(&ContentComponentV2::Media)
            .unwrap()
            .padding = "unknown".into();
        assert_eq!(
            spec.validate().unwrap_err().code,
            DesignIssueCodeV2::UnknownToken
        );
    }
}
