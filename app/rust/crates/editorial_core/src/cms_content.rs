//! Canonical authored page content. Pure structural validation only:
//! references do not attest existence, scope, freshness or publication authority.

pub mod batch;
pub mod compare;
use std::{collections::BTreeSet, fmt};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_CONTENT_TEXT_BYTES: usize = 128 * 1024;
pub const MAX_CONTENT_BLOCKS: usize = 128;
pub const MAX_CONTENT_EVIDENCE: usize = 16;
const MAX_COLLECTION: usize = 128;
const MAX_CONTENT_ITEMS: usize = 8192;
const MAX_HISTORY_ROWS: u16 = 50;
const MAX_CONTENT_EDITS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentLinkV1 {
    Page { page_key: String },
    External { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InlineContentV1 {
    Text { text: String },
    Strong { text: String },
    Emphasis { text: String },
    Link { text: String, target: ContentLinkV1 },
}

/// Exact references to existing authoritative records, not caller assertions
/// of verification. The CMS owner must resolve these under the page scope.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentEvidenceV1 {
    Knowledge {
        context_key: String,
        claim_key: String,
        revision: u64,
        receipt_hash: String,
    },
    Source {
        context_key: String,
        source_key: String,
        snapshot_ref: String,
        section_id: String,
        section_content_hash: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentMediaV1 {
    pub storage_key: String,
    pub content_hash: String,
    /// Empty alt is intentional only for decorative media.
    pub alt: String,
    pub decorative: bool,
    pub caption: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentCardV1 {
    pub title: String,
    pub description: String,
    pub target: ContentLinkV1,
    pub media: Option<ContentMediaV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentQuestionV1 {
    pub question: String,
    pub answer: Vec<InlineContentV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentTableColumnV1 {
    pub label: String,
    pub unit: Option<String>,
}

/// Exact fixed-scale integers avoid floating-point rounding in authored
/// chart snapshots. Layout and visualization style belong to Design.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentChartSeriesV1 {
    pub label: String,
    pub unit: Option<String>,
    pub decimal_places: u8,
    pub values: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlockBodyV1 {
    Heading {
        level: u8,
        text: String,
    },
    Text {
        runs: Vec<InlineContentV1>,
    },
    List {
        ordered: bool,
        items: Vec<Vec<InlineContentV1>>,
    },
    Table {
        columns: Vec<ContentTableColumnV1>,
        rows: Vec<Vec<String>>,
    },
    Media {
        media: ContentMediaV1,
    },
    Cards {
        cards: Vec<ContentCardV1>,
    },
    Faq {
        items: Vec<ContentQuestionV1>,
    },
    Quote {
        text: String,
        source: ContentEvidenceV1,
    },
    Chart {
        categories: Vec<String>,
        series: Vec<ContentChartSeriesV1>,
    },
    CallToAction {
        label: String,
        target: ContentLinkV1,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentBlockV1 {
    pub key: String,
    pub body: ContentBlockBodyV1,
    #[serde(default)]
    #[schemars(length(max = MAX_COLLECTION))]
    pub evidence: Vec<ContentEvidenceV1>,
}

/// Full authored snapshot. Page identity, locale, revision and actor are
/// owned by the persisted CMS envelope, not duplicated in the document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageContentV1 {
    pub title: String,
    pub meta_description: Option<String>,
    #[schemars(length(max = MAX_CONTENT_BLOCKS))]
    pub blocks: Vec<ContentBlockV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContentIssueCodeV1 {
    InvalidText,
    InvalidKey,
    DuplicateBlock,
    InvalidHeading,
    InvalidLink,
    InvalidReference,
    DuplicateEvidence,
    InvalidMedia,
    InvalidTable,
    InvalidChart,
    CollectionLimit,
    TextBudgetExceeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentValidationIssueV1 {
    /// None denotes a document-level field or aggregate budget.
    pub block_index: Option<usize>,
    pub code: ContentIssueCodeV1,
}

impl fmt::Display for ContentValidationIssueV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "content {:?} at block {:?}", self.code, self.block_index)
    }
}

impl std::error::Error for ContentValidationIssueV1 {}

type Code = ContentIssueCodeV1;
type Checked = Result<(), Code>;

fn key(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.trim() == value
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Default)]
struct ContentBudget {
    text_bytes: usize,
    items: usize,
}

impl ContentBudget {
    fn text(&mut self, value: &str, max: usize, allow_empty: bool) -> Checked {
        if value.len() > max
            || (!allow_empty && value.trim().is_empty())
            || value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            return Err(Code::InvalidText);
        }
        self.items += 1;
        if self.items > MAX_CONTENT_ITEMS {
            return Err(Code::CollectionLimit);
        }
        self.text_bytes = self
            .text_bytes
            .checked_add(value.len())
            .ok_or(Code::TextBudgetExceeded)?;
        if self.text_bytes > MAX_CONTENT_TEXT_BYTES {
            return Err(Code::TextBudgetExceeded);
        }
        Ok(())
    }

    fn key(&mut self, value: &str) -> Checked {
        if !key(value) {
            return Err(Code::InvalidKey);
        }
        self.text(value, 128, false)
    }

    fn optional_text(&mut self, value: &Option<String>, max: usize) -> Checked {
        if let Some(value) = value {
            self.text(value, max, false)?;
        }
        Ok(())
    }
}

fn bounded(len: usize) -> Checked {
    if len == 0 || len > MAX_COLLECTION {
        return Err(Code::CollectionLimit);
    }
    Ok(())
}

impl ContentLinkV1 {
    fn validate(&self, budget: &mut ContentBudget) -> Checked {
        match self {
            Self::Page { page_key } => budget.key(page_key),
            Self::External { url } => {
                budget.text(url, 2048, false)?;
                let parsed = Url::parse(url).map_err(|_| Code::InvalidLink)?;
                if !(url.starts_with("https://") || url.starts_with("http://"))
                    || url.contains('\\')
                    || !matches!(parsed.scheme(), "https" | "http")
                    || parsed.host_str().is_none()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || url.chars().any(char::is_whitespace)
                {
                    return Err(Code::InvalidLink);
                }
                Ok(())
            }
        }
    }
}

fn validate_runs(runs: &[InlineContentV1], budget: &mut ContentBudget) -> Checked {
    bounded(runs.len())?;
    for run in runs {
        match run {
            InlineContentV1::Text { text }
            | InlineContentV1::Strong { text }
            | InlineContentV1::Emphasis { text } => budget.text(text, 16384, false)?,
            InlineContentV1::Link { text, target } => {
                budget.text(text, 4096, false)?;
                target.validate(budget)?;
            }
        }
    }
    Ok(())
}

impl ContentEvidenceV1 {
    fn validate(&self, budget: &mut ContentBudget) -> Checked {
        match self {
            Self::Knowledge {
                context_key,
                claim_key,
                revision,
                receipt_hash,
            } => {
                budget.text(context_key, 512, false)?;
                budget.key(claim_key)?;
                if *revision == 0 || *revision > i64::MAX as u64 || !digest(receipt_hash) {
                    return Err(Code::InvalidReference);
                }
                budget.text(receipt_hash, 64, false)?;
            }
            Self::Source {
                context_key,
                source_key,
                snapshot_ref,
                section_id,
                section_content_hash,
            } => {
                budget.text(context_key, 512, false)?;
                for (value, limit) in [(source_key, 4096), (snapshot_ref, 512), (section_id, 512)] {
                    if value.trim() != value || value.chars().any(char::is_control) {
                        return Err(Code::InvalidReference);
                    }
                    budget.text(value, limit, false)?;
                }
                if !digest(section_content_hash) {
                    return Err(Code::InvalidReference);
                }
                budget.text(section_content_hash, 64, false)?;
            }
        }
        Ok(())
    }
}

impl ContentMediaV1 {
    fn validate(&self, budget: &mut ContentBudget) -> Checked {
        budget.text(&self.storage_key, 512, false)?;
        if !digest(&self.content_hash)
            || (self.decorative && !self.alt.is_empty())
            || (!self.decorative && self.alt.trim().is_empty())
        {
            return Err(Code::InvalidMedia);
        }
        budget.text(&self.content_hash, 64, false)?;
        budget.text(&self.alt, 2048, self.decorative)?;
        budget.optional_text(&self.caption, 4096)
    }
}

impl ContentBlockBodyV1 {
    fn validate(&self, budget: &mut ContentBudget) -> Checked {
        match self {
            Self::Heading { level, text } => {
                if !(1..=6).contains(level) {
                    return Err(Code::InvalidHeading);
                }
                budget.text(text, 4096, false)?;
            }
            Self::Text { runs } => validate_runs(runs, budget)?,
            Self::List { items, .. } => {
                bounded(items.len())?;
                for item in items {
                    validate_runs(item, budget)?;
                }
            }
            Self::Table { columns, rows } => {
                bounded(columns.len())?;
                bounded(rows.len())?;
                if columns.len() > 32 || rows.iter().any(|row| row.len() != columns.len()) {
                    return Err(Code::InvalidTable);
                }
                for column in columns {
                    budget.text(&column.label, 512, false)?;
                    budget.optional_text(&column.unit, 128)?;
                }
                for row in rows {
                    for cell in row {
                        budget.text(cell, 4096, true)?;
                    }
                }
            }
            Self::Media { media } => media.validate(budget)?,
            Self::Cards { cards } => {
                bounded(cards.len())?;
                for card in cards {
                    budget.text(&card.title, 4096, false)?;
                    budget.text(&card.description, 8192, false)?;
                    card.target.validate(budget)?;
                    if let Some(media) = &card.media {
                        media.validate(budget)?;
                    }
                }
            }
            Self::Faq { items } => {
                bounded(items.len())?;
                for item in items {
                    budget.text(&item.question, 4096, false)?;
                    validate_runs(&item.answer, budget)?;
                }
            }
            Self::Quote { text, source } => {
                budget.text(text, 16384, false)?;
                if !matches!(source, ContentEvidenceV1::Source { .. }) {
                    return Err(Code::InvalidReference);
                }
                source.validate(budget)?;
            }
            Self::Chart { categories, series } => {
                bounded(categories.len())?;
                bounded(series.len())?;
                if series.len() > 16 {
                    return Err(Code::InvalidChart);
                }
                for category in categories {
                    budget.text(category, 512, false)?;
                }
                for data in series {
                    if data.decimal_places > 9 || data.values.len() != categories.len() {
                        return Err(Code::InvalidChart);
                    }
                    budget.text(&data.label, 512, false)?;
                    budget.optional_text(&data.unit, 128)?;
                }
            }
            Self::CallToAction { label, target } => {
                budget.text(label, 512, false)?;
                target.validate(budget)?;
            }
        }
        Ok(())
    }
}

impl PageContentV1 {
    /// Unique exact references, including standalone quote sources.
    pub fn evidence_references(&self) -> BTreeSet<&ContentEvidenceV1> {
        self.blocks
            .iter()
            .flat_map(|block| {
                block.evidence.iter().chain(match &block.body {
                    ContentBlockBodyV1::Quote { source, .. } => Some(source),
                    _ => None,
                })
            })
            .collect()
    }

    /// No required editorial roles, topic-specific templates, claims, provider
    /// calls or mandatory block sequence. Publication quality is separate.
    pub fn validate_structure(&self) -> Result<(), ContentValidationIssueV1> {
        let document_issue = |code| ContentValidationIssueV1 {
            block_index: None,
            code,
        };
        let mut budget = ContentBudget::default();
        budget
            .text(&self.title, 4096, false)
            .map_err(document_issue)?;
        budget
            .optional_text(&self.meta_description, 4096)
            .map_err(document_issue)?;
        if self.blocks.len() > MAX_CONTENT_BLOCKS
            || self.evidence_references().len() > MAX_CONTENT_EVIDENCE
        {
            return Err(document_issue(Code::CollectionLimit));
        }
        let mut keys = BTreeSet::new();
        for (index, block) in self.blocks.iter().enumerate() {
            let issue = |code| ContentValidationIssueV1 {
                block_index: Some(index),
                code,
            };
            budget.key(&block.key).map_err(issue)?;
            if !keys.insert(&block.key) {
                return Err(issue(Code::DuplicateBlock));
            }
            block.body.validate(&mut budget).map_err(issue)?;
            if block.evidence.len() > MAX_COLLECTION {
                return Err(issue(Code::CollectionLimit));
            }
            let mut evidence = BTreeSet::new();
            for reference in &block.evidence {
                reference.validate(&mut budget).map_err(issue)?;
                if !evidence.insert(reference) {
                    return Err(issue(Code::DuplicateEvidence));
                }
            }
        }
        Ok(())
    }
}

/// Business selector returned by site inventory. Tenant ownership is checked
/// again by the installed PG owner; the caller cannot select its own principal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentPageV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub page_key: String,
}

impl CmsContentPageV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        self.tenant_id == tenant
            && key(tenant)
            && (1..=64).contains(&self.site_key.len())
            && self.site_key.as_bytes()[0].is_ascii_alphanumeric()
            && self
                .site_key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
            && key(&self.page_key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentCommitV1 {
    pub page: CmsContentPageV1,
    /// None only for an empty page. For explicit legacy adoption, use the
    /// observed current legacy revision and supply a complete typed snapshot.
    pub expected_revision_id: Option<String>,
    pub reason: String,
    pub content: PageContentV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CmsContentFailureV1 {
    AdmissionDenied,
    InvalidInput,
    Structure { issue: ContentValidationIssueV1 },
    RevisionConflict,
    ReceiptInvalid,
    PersistenceUnavailable,
    OutcomeUnknown,
    GovernancePending,
    WireInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl operation_protocol::OwnerFailureSchema for CmsContentFailureV1 {
    const SCHEMA_ID: &'static str = "cms.content.failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl CmsContentFailureV1 {
    /// Only stable codes and the structural block index cross the diagnostic
    /// boundary. No authored content, URLs or evidence bytes are included.
    pub fn diagnostic_message(&self) -> String {
        use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
        let (code, item_index) = match self {
            Self::Structure { issue } => {
                let code = match issue.code {
                    ContentIssueCodeV1::InvalidText => "invalid_text",
                    ContentIssueCodeV1::InvalidKey => "invalid_key",
                    ContentIssueCodeV1::DuplicateBlock => "duplicate_block",
                    ContentIssueCodeV1::InvalidHeading => "invalid_heading",
                    ContentIssueCodeV1::InvalidLink => "invalid_link",
                    ContentIssueCodeV1::InvalidReference => "invalid_reference",
                    ContentIssueCodeV1::DuplicateEvidence => "duplicate_evidence",
                    ContentIssueCodeV1::InvalidMedia => "invalid_media",
                    ContentIssueCodeV1::InvalidTable => "invalid_table",
                    ContentIssueCodeV1::InvalidChart => "invalid_chart",
                    ContentIssueCodeV1::CollectionLimit => "collection_limit",
                    ContentIssueCodeV1::TextBudgetExceeded => "text_budget_exceeded",
                };
                (
                    format!("cms.content.structure.{code}"),
                    issue
                        .block_index
                        .and_then(|index| u32::try_from(index).ok()),
                )
            }
            failure => (failure.to_string(), None),
        };
        OwnerFailureDiagnosticV1 { code, item_index }.temporal_message()
    }

    pub fn retryable(&self) -> bool {
        matches!(self, Self::GovernancePending | Self::PersistenceUnavailable)
    }
}

impl fmt::Display for CmsContentFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AdmissionDenied => "cms.content.admission_denied",
            Self::InvalidInput => "cms.content.invalid_input",
            Self::Structure { issue } => return write!(f, "cms.content.structure: {issue}"),
            Self::RevisionConflict => "cms.content.revision_conflict",
            Self::ReceiptInvalid => "cms.content.receipt_invalid",
            Self::PersistenceUnavailable => "cms.content.persistence_unavailable",
            Self::OutcomeUnknown => "cms.content.outcome_unknown",
            Self::GovernancePending => "cms.content.governance_pending",
            Self::WireInvalid => "cms.content.wire_invalid",
            Self::ResultTooLarge => "cms.content.result_too_large",
            Self::OwnerNotInstalled => "cms.content.owner_not_installed",
        })
    }
}

impl std::error::Error for CmsContentFailureV1 {}

fn valid_reason(reason: &str) -> bool {
    (1..=2048).contains(&reason.len())
        && !reason.trim().is_empty()
        && !reason.chars().any(char::is_control)
}

impl CmsContentCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if self
            .expected_revision_id
            .as_ref()
            .is_some_and(|id| !key(id))
            || !valid_reason(&self.reason)
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        self.content
            .validate_structure()
            .map_err(|issue| CmsContentFailureV1::Structure { issue })
    }
}

/// Compact changes to a saved content snapshot. A replacement keeps the
/// stable block identity and explicitly supplies its new evidence references.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CmsContentEditV1 {
    SetTitle {
        title: String,
    },
    SetDescription {
        meta_description: Option<String>,
    },
    ReplaceBlock {
        block: ContentBlockV1,
    },
    InsertBlock {
        after: Option<String>,
        block: ContentBlockV1,
    },
    RemoveBlock {
        block_key: String,
    },
    MoveBlock {
        block_key: String,
        after: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentPatchV1 {
    pub page: CmsContentPageV1,
    pub expected_revision_id: String,
    pub reason: String,
    #[schemars(length(min = 1, max = MAX_CONTENT_EDITS))]
    pub edits: Vec<CmsContentEditV1>,
}

impl CmsContentPatchV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.expected_revision_id)
            || !valid_reason(&self.reason)
            || !(1..=MAX_CONTENT_EDITS).contains(&self.edits.len())
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }

    pub fn materialize(
        &self,
        base: &PageContentV1,
        tenant: &str,
    ) -> Result<CmsContentCommitV1, CmsContentFailureV1> {
        self.validate(tenant)?;
        let mut content = base.clone();
        let position = |blocks: &[ContentBlockV1], key: &str| {
            blocks
                .iter()
                .position(|block| block.key == key)
                .ok_or(CmsContentFailureV1::InvalidInput)
        };
        let insertion = |blocks: &[ContentBlockV1], after: &Option<String>| {
            after
                .as_deref()
                .map_or(Ok(0), |key| position(blocks, key).map(|index| index + 1))
        };
        for edit in &self.edits {
            match edit {
                CmsContentEditV1::SetTitle { title } => content.title = title.clone(),
                CmsContentEditV1::SetDescription { meta_description } => {
                    content.meta_description = meta_description.clone();
                }
                CmsContentEditV1::ReplaceBlock { block } => {
                    let index = position(&content.blocks, &block.key)?;
                    content.blocks[index] = block.clone();
                }
                CmsContentEditV1::InsertBlock { after, block } => {
                    if content.blocks.iter().any(|item| item.key == block.key) {
                        return Err(CmsContentFailureV1::InvalidInput);
                    }
                    let index = insertion(&content.blocks, after)?;
                    content.blocks.insert(index, block.clone());
                }
                CmsContentEditV1::RemoveBlock { block_key } => {
                    let index = position(&content.blocks, block_key)?;
                    content.blocks.remove(index);
                }
                CmsContentEditV1::MoveBlock { block_key, after } => {
                    let index = position(&content.blocks, block_key)?;
                    let block = content.blocks.remove(index);
                    let index = insertion(&content.blocks, after)?;
                    content.blocks.insert(index, block);
                }
            }
            if content.blocks.len() > MAX_CONTENT_BLOCKS {
                return Err(CmsContentFailureV1::InvalidInput);
            }
        }
        let result = CmsContentCommitV1 {
            page: self.page.clone(),
            expected_revision_id: Some(self.expected_revision_id.clone()),
            reason: self.reason.clone(),
            content,
        };
        result.validate(tenant)?;
        Ok(result)
    }
}

/// One public commit operation, two mutually exclusive input shapes.
/// Full creation/replacement and compact edits share one persisted snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum CmsContentWriteV1 {
    Full(CmsContentCommitV1),
    Patch(CmsContentPatchV1),
}

impl CmsContentWriteV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        match self {
            Self::Full(request) => request.validate(tenant),
            Self::Patch(request) => request.validate(tenant),
        }
    }
}

/// Exact persistence receipt, not proof of content quality or public delivery.
/// The hash pins the original input bytes, not a separately editable body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReceiptV1 {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    pub number: u64,
    pub base_revision_id: Option<String>,
    pub principal: String,
    pub reason: String,
    pub content: PageContentV1,
    pub dispatch_key: String,
    pub input_sha256: String,
}

impl CmsContentReceiptV1 {
    pub fn validate_for(
        &self,
        request: &CmsContentCommitV1,
        dispatch: &str,
        input_sha256: &str,
    ) -> Result<(), CmsContentFailureV1> {
        if self.page != request.page
            || self.base_revision_id != request.expected_revision_id
            || self.content != request.content
            || self.reason != request.reason
            || !key(&self.revision_id)
            || self.base_revision_id.as_ref() == Some(&self.revision_id)
            || self.number == 0
            || (self.number > 1 && self.base_revision_id.is_none())
            || !(1..=256).contains(&self.principal.len())
            || self.principal.chars().any(char::is_control)
            || !digest(dispatch)
            || self.dispatch_key != dispatch
            || !digest(input_sha256)
            || self.input_sha256 != input_sha256
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// Resolve an existing page by its stable key or current site-relative URL.
/// The read returns the canonical page identity for all later mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentUrlPageV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub url_path: String,
}

pub(crate) fn content_url_path_valid(path: &str) -> bool {
    path == "/"
        || (path.len() <= 512
            && path.starts_with('/')
            && !path.contains("//")
            && !path.contains(['?', '#', '\\', '%'])
            && !path.chars().any(|c| c.is_control() || c.is_whitespace())
            && path
                .trim_matches('/')
                .split('/')
                .all(|part| !part.is_empty() && !matches!(part, "." | "..")))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum CmsContentReadPageV1 {
    Key(CmsContentPageV1),
    Url(CmsContentUrlPageV1),
}

impl CmsContentReadPageV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        match self {
            Self::Key(page) => page.valid_for(tenant),
            Self::Url(page) => {
                let identity = CmsContentPageV1 {
                    tenant_id: page.tenant_id.clone(),
                    site_key: page.site_key.clone(),
                    page_key: "url".into(),
                };
                identity.valid_for(tenant) && content_url_path_valid(&page.url_path)
            }
        }
    }

    fn matches(&self, page: &CmsContentPageV1, url_path: &str) -> bool {
        match self {
            Self::Key(expected) => expected == page,
            Self::Url(expected) => {
                expected.tenant_id == page.tenant_id
                    && expected.site_key == page.site_key
                    && expected.url_path.trim_end_matches('/') == url_path.trim_end_matches('/')
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReadV1 {
    pub page: CmsContentReadPageV1,
    /// None selects the latest authored revision, not the public revision.
    pub revision_id: Option<String>,
}

impl CmsContentReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if self.revision_id.as_ref().is_some_and(|id| !key(id)) {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsContentStatusV1 {
    Draft,
    ReviewRequired,
    Approved,
    Blocked,
    Published,
    Superseded,
    RolledBack,
    Deprecated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CmsContentSelectionV1 {
    Empty,
    Missing,
    LegacyHistory,
    Legacy {
        revision_id: String,
        status: CmsContentStatusV1,
        title: String,
        meta_description: String,
        /// Actual saved Markdown, if present in the legacy revision.
        markdown: Option<String>,
    },
    Authored {
        status: CmsContentStatusV1,
        review_number: u64,
        receipt: Box<CmsContentReceiptV1>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentStateV1 {
    pub page: CmsContentPageV1,
    pub url_path: String,
    pub latest_authored_revision_id: Option<String>,
    /// Existing CMS pointer before adoption; never an inferred draft version.
    pub current_legacy_revision_id: Option<String>,
    /// Observation of persisted CMS publication state, not public HTTPS proof.
    pub observed_published_revision_id: Option<String>,
    pub selection: CmsContentSelectionV1,
}

impl CmsContentStateV1 {
    pub fn validate_for(&self, request: &CmsContentReadV1) -> Result<(), CmsContentFailureV1> {
        let expected = request
            .revision_id
            .as_ref()
            .or(self.latest_authored_revision_id.as_ref())
            .or(self.current_legacy_revision_id.as_ref());
        if !request.page.matches(&self.page, &self.url_path)
            || !self.page.valid_for(&self.page.tenant_id)
            || !content_url_path_valid(&self.url_path)
            || self
                .latest_authored_revision_id
                .as_ref()
                .is_some_and(|id| !key(id))
            || self
                .current_legacy_revision_id
                .as_ref()
                .is_some_and(|id| !key(id))
            || self
                .observed_published_revision_id
                .as_ref()
                .is_some_and(|id| !key(id))
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        let valid = match &self.selection {
            CmsContentSelectionV1::Empty => {
                expected.is_none() && self.observed_published_revision_id.is_none()
            }
            CmsContentSelectionV1::Missing => {
                request.revision_id.is_some()
                    && request.revision_id != self.latest_authored_revision_id
            }
            CmsContentSelectionV1::LegacyHistory => expected.is_none(),
            CmsContentSelectionV1::Legacy {
                revision_id,
                title,
                meta_description,
                markdown,
                ..
            } => {
                expected == Some(revision_id)
                    && self.latest_authored_revision_id.as_ref() != Some(revision_id)
                    && key(revision_id)
                    && title.len() <= 4096
                    && meta_description.len() <= 4096
                    && markdown
                        .as_ref()
                        .is_none_or(|body| body.len() <= 384 * 1024)
            }
            CmsContentSelectionV1::Authored {
                receipt,
                review_number,
                ..
            } => {
                let restored = CmsContentCommitV1 {
                    page: self.page.clone(),
                    expected_revision_id: receipt.base_revision_id.clone(),
                    reason: receipt.reason.clone(),
                    content: receipt.content.clone(),
                };
                *review_number <= i64::MAX as u64
                    && expected == Some(&receipt.revision_id)
                    && self.latest_authored_revision_id.is_some()
                    && restored.validate(&self.page.tenant_id).is_ok()
                    && receipt
                        .validate_for(&restored, &receipt.dispatch_key, &receipt.input_sha256)
                        .is_ok()
            }
        };
        if !valid {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// Compact authored history, newest first. An exclusive cursor is stable
/// under concurrent appends. Status is observed at read time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentHistoryV1 {
    pub page: CmsContentPageV1,
    pub before_number: Option<u64>,
    #[schemars(range(min = 1, max = MAX_HISTORY_ROWS))]
    pub limit: u16,
}

impl CmsContentHistoryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !(1..=MAX_HISTORY_ROWS).contains(&self.limit)
            || self
                .before_number
                .is_some_and(|number| number == 0 || number > i64::MAX as u64)
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentHistoryEntryV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<batch::BatchOrigin>,
    pub revision_id: String,
    pub number: u64,
    pub base_revision_id: Option<String>,
    pub principal: String,
    pub reason: String,
    pub title: String,
    pub status: CmsContentStatusV1,
    pub created_at_utc_seconds: u64,
    pub dispatch_key: String,
    pub input_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentHistoryPageV1 {
    pub page: CmsContentPageV1,
    pub entries: Vec<CmsContentHistoryEntryV1>,
    pub next_before_number: Option<u64>,
    /// Historical editorial data exists but is not represented as authored blocks.
    pub legacy_history: bool,
}

impl CmsContentHistoryPageV1 {
    pub fn validate_for(&self, request: &CmsContentHistoryV1) -> Result<(), CmsContentFailureV1> {
        request.validate(&request.page.tenant_id)?;
        if self.page != request.page || self.entries.len() > usize::from(request.limit) {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        let mut previous = request.before_number;
        let mut ids = BTreeSet::new();
        for entry in &self.entries {
            if entry.number == 0
                || entry.number > i64::MAX as u64
                || previous.is_some_and(|number| number <= entry.number)
                || !key(&entry.revision_id)
                || !ids.insert(&entry.revision_id)
                || (entry.number > 1 && entry.base_revision_id.is_none())
                || entry.base_revision_id.as_ref().is_some_and(|id| !key(id))
                || entry.base_revision_id.as_ref() == Some(&entry.revision_id)
                || !(1..=256).contains(&entry.principal.len())
                || entry.principal.chars().any(char::is_control)
                || !valid_reason(&entry.reason)
                || entry.title.trim().is_empty()
                || entry.title.len() > 4096
                || !digest(&entry.dispatch_key)
                || !digest(&entry.input_sha256)
            {
                return Err(CmsContentFailureV1::ReceiptInvalid);
            }
            previous = Some(entry.number);
        }
        if self.next_before_number.is_some()
            && (self.entries.len() != usize::from(request.limit)
                || self.entries.last().map(|entry| entry.number) != self.next_before_number
                || self.next_before_number == Some(1))
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// An editorial decision on a specific authored revision, not human
/// publication authorization. The installed policy grants review separately
/// from content authoring; the owner derives the actual principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsContentReviewActionV1 {
    Request,
    Approve,
    Block,
    Reopen,
}

impl CmsContentReviewActionV1 {
    pub fn transition(self, status: CmsContentStatusV1) -> Option<CmsContentStatusV1> {
        use CmsContentReviewActionV1 as Action;
        use CmsContentStatusV1 as Status;
        match (self, status) {
            (Action::Request, Status::Draft) => Some(Status::ReviewRequired),
            (Action::Approve, Status::ReviewRequired) => Some(Status::Approved),
            (Action::Block, Status::ReviewRequired | Status::Approved) => Some(Status::Blocked),
            (Action::Reopen, Status::Approved | Status::Blocked) => Some(Status::ReviewRequired),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReviewV1 {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    /// Compare-and-set over every review event, including reopen/approve cycles.
    pub expected_review_number: u64,
    pub action: CmsContentReviewActionV1,
    pub reason: String,
}

impl CmsContentReviewV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.revision_id)
            || self.expected_review_number >= i64::MAX as u64
            || !valid_reason(&self.reason)
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReviewReceiptV1 {
    pub request: CmsContentReviewV1,
    pub review_number: u64,
    pub previous_status: CmsContentStatusV1,
    pub status: CmsContentStatusV1,
    pub principal: String,
    pub revision_input_sha256: String,
    pub dispatch_key: String,
    pub input_sha256: String,
}

impl CmsContentReviewReceiptV1 {
    pub fn validate_for(
        &self,
        request: &CmsContentReviewV1,
        dispatch: &str,
        input_sha256: &str,
    ) -> Result<(), CmsContentFailureV1> {
        request.validate(&request.page.tenant_id)?;
        if &self.request != request
            || self.review_number != request.expected_review_number + 1
            || request.action.transition(self.previous_status) != Some(self.status)
            || !(1..=256).contains(&self.principal.len())
            || self.principal.chars().any(char::is_control)
            || !digest(&self.revision_input_sha256)
            || !digest(dispatch)
            || self.dispatch_key != dispatch
            || !digest(input_sha256)
            || self.input_sha256 != input_sha256
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// Compare two exact immutable snapshots of the same page. Indices are
/// zero-based positions; a shift may be caused by an insertion or deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentCompareV1 {
    pub page: CmsContentPageV1,
    pub from_revision_id: String,
    pub to_revision_id: String,
}

impl CmsContentCompareV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.from_revision_id) || !key(&self.to_revision_id) {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentBlockChangeV1 {
    pub block_key: String,
    pub from_index: Option<usize>,
    pub to_index: Option<usize>,
    pub body_changed: bool,
    pub evidence_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentComparisonV1 {
    pub request: CmsContentCompareV1,
    pub title_changed: bool,
    pub description_changed: bool,
    pub changes: Vec<CmsContentBlockChangeV1>,
}

impl CmsContentComparisonV1 {
    pub fn between(
        request: &CmsContentCompareV1,
        from: &PageContentV1,
        to: &PageContentV1,
    ) -> Result<Self, CmsContentFailureV1> {
        request.validate(&request.page.tenant_id)?;
        for content in [from, to] {
            content
                .validate_structure()
                .map_err(|issue| CmsContentFailureV1::Structure { issue })?;
        }
        let keys: BTreeSet<_> = from
            .blocks
            .iter()
            .chain(&to.blocks)
            .map(|block| &block.key)
            .collect();
        let mut changes = Vec::new();
        for key in keys {
            let before = from.blocks.iter().position(|block| &block.key == key);
            let after = to.blocks.iter().position(|block| &block.key == key);
            let (body_changed, evidence_changed) = match (before, after) {
                (Some(i), Some(j)) => {
                    let old = &from.blocks[i];
                    let new = &to.blocks[j];
                    (old.body != new.body, old.evidence != new.evidence)
                }
                _ => (false, false),
            };
            if before != after || body_changed || evidence_changed {
                changes.push(CmsContentBlockChangeV1 {
                    block_key: key.clone(),
                    from_index: before,
                    to_index: after,
                    body_changed,
                    evidence_changed,
                });
            }
        }
        Ok(Self {
            request: request.clone(),
            title_changed: from.title != to.title,
            description_changed: from.meta_description != to.meta_description,
            changes,
        })
    }
}

/// Read the immutable editorial decision receipts, newest first. The cursor
/// is an exclusive review number within one exact content revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReviewHistoryV1 {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    pub before_number: Option<u64>,
    #[schemars(range(min = 1, max = MAX_HISTORY_ROWS))]
    pub limit: u16,
}

impl CmsContentReviewHistoryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.revision_id)
            || !(1..=MAX_HISTORY_ROWS).contains(&self.limit)
            || self
                .before_number
                .is_some_and(|number| number == 0 || number > i64::MAX as u64)
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReviewHistoryEntryV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<batch::ReviewContext>,
    pub receipt: CmsContentReviewReceiptV1,
    pub occurred_at_utc_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentReviewHistoryPageV1 {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    pub revision_input_sha256: String,
    pub entries: Vec<CmsContentReviewHistoryEntryV1>,
    pub next_before_number: Option<u64>,
}

impl CmsContentReviewHistoryPageV1 {
    pub fn validate_for(
        &self,
        request: &CmsContentReviewHistoryV1,
    ) -> Result<(), CmsContentFailureV1> {
        request.validate(&request.page.tenant_id)?;
        if self.page != request.page
            || self.revision_id != request.revision_id
            || !digest(&self.revision_input_sha256)
            || self.entries.len() > usize::from(request.limit)
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        let mut previous = request.before_number;
        let mut newer_status = None;
        for entry in &self.entries {
            let receipt = &entry.receipt;
            receipt.validate_for(
                &receipt.request,
                &receipt.dispatch_key,
                &receipt.input_sha256,
            )?;
            if receipt.request.page != self.page
                || receipt.request.revision_id != self.revision_id
                || receipt.revision_input_sha256 != self.revision_input_sha256
                || previous.is_some_and(|number| number <= receipt.review_number)
                || newer_status.is_some_and(|status| status != receipt.status)
            {
                return Err(CmsContentFailureV1::ReceiptInvalid);
            }
            previous = Some(receipt.review_number);
            newer_status = Some(receipt.previous_status);
        }
        if self.next_before_number.is_some()
            && (self.entries.len() != usize::from(request.limit)
                || self.entries.last().map(|entry| entry.receipt.review_number)
                    != self.next_before_number
                || self.next_before_number == Some(1))
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

/// Select the latest editorially approved authored revision and independently
/// assess its knowledge dependencies. This is not a public release permit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentApprovedRequestV1 {
    pub page: CmsContentPageV1,
    pub revision_id: String,
}

impl CmsContentApprovedRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if !self.page.valid_for(tenant) {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.revision_id) {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsEvidenceStateV1 {
    KnowledgeHistorical,
    KnowledgeCurrent,
    KnowledgeSuperseded,
    KnowledgeHeld,
    KnowledgeRevoked,
    SourceExact,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsEvidenceFindingV1 {
    pub reference: ContentEvidenceV1,
    pub state: CmsEvidenceStateV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsContentApprovedV1 {
    pub revision: CmsContentReceiptV1,
    pub decision: CmsContentReviewReceiptV1,
    pub evidence: Vec<CmsEvidenceFindingV1>,
    /// Current knowledge eligibility only, not source reproduction rights,
    /// media admission, site quality, human release permission or delivery.
    pub knowledge_current: bool,
}

impl CmsContentApprovedV1 {
    pub fn validate_for(
        &self,
        request: &CmsContentApprovedRequestV1,
    ) -> Result<(), CmsContentFailureV1> {
        request.validate(&request.page.tenant_id)?;
        let revision = &self.revision;
        let restored = CmsContentCommitV1 {
            page: revision.page.clone(),
            expected_revision_id: revision.base_revision_id.clone(),
            reason: revision.reason.clone(),
            content: revision.content.clone(),
        };
        restored.validate(&request.page.tenant_id)?;
        revision.validate_for(&restored, &revision.dispatch_key, &revision.input_sha256)?;
        let decision = &self.decision;
        decision.validate_for(
            &decision.request,
            &decision.dispatch_key,
            &decision.input_sha256,
        )?;
        let mut refs = revision.content.evidence_references();
        if revision.page != request.page
            || revision.revision_id != request.revision_id
            || decision.request.page != request.page
            || decision.request.revision_id != request.revision_id
            || decision.request.action != CmsContentReviewActionV1::Approve
            || decision.status != CmsContentStatusV1::Approved
            || decision.revision_input_sha256 != revision.input_sha256
            || self.evidence.len() != refs.len()
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        for item in &self.evidence {
            let compatible = match &item.reference {
                ContentEvidenceV1::Source { .. } => item.state == CmsEvidenceStateV1::SourceExact,
                ContentEvidenceV1::Knowledge { .. } => matches!(
                    item.state,
                    CmsEvidenceStateV1::KnowledgeCurrent
                        | CmsEvidenceStateV1::KnowledgeSuperseded
                        | CmsEvidenceStateV1::KnowledgeHeld
                        | CmsEvidenceStateV1::KnowledgeRevoked
                ),
            };
            if !compatible || !refs.remove(&item.reference) {
                return Err(CmsContentFailureV1::ReceiptInvalid);
            }
        }
        let current = self.evidence.iter().all(|finding| {
            matches!(
                finding.state,
                CmsEvidenceStateV1::KnowledgeCurrent | CmsEvidenceStateV1::SourceExact
            )
        });
        if current != self.knowledge_current {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_by_url_returns_canonical_identity_and_rejects_foreign_or_invalid_paths() {
        let page = CmsContentPageV1 {
            tenant_id: "tenant".into(),
            site_key: "example".into(),
            page_key: "page-1".into(),
        };
        let request = CmsContentReadV1 {
            page: CmsContentReadPageV1::Url(CmsContentUrlPageV1 {
                tenant_id: page.tenant_id.clone(),
                site_key: page.site_key.clone(),
                url_path: "/pl/kontakt".into(),
            }),
            revision_id: None,
        };
        let mut state = CmsContentStateV1 {
            page,
            url_path: "/pl/kontakt/".into(),
            latest_authored_revision_id: None,
            current_legacy_revision_id: None,
            observed_published_revision_id: None,
            selection: CmsContentSelectionV1::Empty,
        };
        assert!(request.validate("tenant").is_ok());
        assert!(state.validate_for(&request).is_ok());
        state.url_path = "/pl/other/".into();
        assert!(state.validate_for(&request).is_err());
        assert!(request.validate("foreign").is_err());
        assert!(!content_url_path_valid("/../kontakt"));
        assert!(!content_url_path_valid("//example.com"));
    }

    #[test]
    fn review_transitions_do_not_publish_or_reapprove_without_reopening() {
        use CmsContentReviewActionV1 as Action;
        use CmsContentStatusV1 as Status;
        assert_eq!(
            Action::Request.transition(Status::Draft),
            Some(Status::ReviewRequired)
        );
        assert_eq!(
            Action::Approve.transition(Status::ReviewRequired),
            Some(Status::Approved)
        );
        assert_eq!(Action::Approve.transition(Status::Approved), None);
        assert_eq!(
            Action::Reopen.transition(Status::Approved),
            Some(Status::ReviewRequired)
        );
        assert_eq!(Action::Reopen.transition(Status::Published), None);
    }

    fn block(key: &str, body: ContentBlockBodyV1) -> ContentBlockV1 {
        ContentBlockV1 {
            key: key.into(),
            body,
            evidence: Vec::new(),
        }
    }

    fn document(blocks: Vec<ContentBlockV1>) -> PageContentV1 {
        PageContentV1 {
            title: "Meble – 家具".into(),
            meta_description: None,
            blocks,
        }
    }

    #[test]
    fn comparison_reports_changed_body_and_positions_without_copying_content() {
        let first = block(
            "intro",
            ContentBlockBodyV1::Heading {
                level: 2,
                text: "Intro".into(),
            },
        );
        let other = block(
            "other",
            ContentBlockBodyV1::Heading {
                level: 2,
                text: "Other".into(),
            },
        );
        let before = document(vec![first.clone(), other.clone()]);
        let mut after = document(vec![other, first]);
        after.title = "Updated".into();
        after.blocks[1].body = ContentBlockBodyV1::Heading {
            level: 2,
            text: "Changed".into(),
        };
        let request = CmsContentCompareV1 {
            page: CmsContentPageV1 {
                tenant_id: "tenant".into(),
                site_key: "example".into(),
                page_key: "page".into(),
            },
            from_revision_id: "revision-1".into(),
            to_revision_id: "revision-2".into(),
        };
        let comparison = CmsContentComparisonV1::between(&request, &before, &after).unwrap();
        assert!(comparison.title_changed);
        assert_eq!(comparison.changes.len(), 2);
        assert_eq!(comparison.changes[0].block_key, "intro");
        assert_eq!(comparison.changes[0].from_index, Some(0));
        assert_eq!(comparison.changes[0].to_index, Some(1));
        assert!(comparison.changes[0].body_changed);
        assert!(!comparison.changes[1].body_changed);
    }

    #[test]
    fn compact_edit_schema_matches_the_owner_budget() {
        let schema = schemars::schema_for!(CmsContentPatchV1);
        let field = &schema.as_value()["properties"]["edits"];
        assert_eq!(field["minItems"], 1);
        assert_eq!(field["maxItems"], 64);
        for (count, valid) in [(0, false), (1, true), (64, true), (65, false)] {
            let patch = CmsContentPatchV1 {
                page: CmsContentPageV1 {
                    tenant_id: "tenant".into(),
                    site_key: "example".into(),
                    page_key: "contact".into(),
                },
                expected_revision_id: "revision-1".into(),
                reason: "Update heading".into(),
                edits: vec![
                    CmsContentEditV1::SetTitle {
                        title: "Contact".into()
                    };
                    count
                ],
            };
            assert_eq!(patch.validate("tenant").is_ok(), valid);
        }
    }

    #[test]
    fn compact_edits_preserve_unmodified_blocks_and_reject_missing_anchors() {
        let first = block(
            "intro",
            ContentBlockBodyV1::Heading {
                level: 2,
                text: "Intro".into(),
            },
        );
        let other = block(
            "other",
            ContentBlockBodyV1::Heading {
                level: 2,
                text: "Other".into(),
            },
        );
        let base = document(vec![first.clone(), other.clone()]);
        let mut patch = CmsContentPatchV1 {
            page: CmsContentPageV1 {
                tenant_id: "tenant".into(),
                site_key: "example".into(),
                page_key: "page".into(),
            },
            expected_revision_id: "revision-1".into(),
            reason: "Improve introduction".into(),
            edits: vec![CmsContentEditV1::ReplaceBlock {
                block: block(
                    "intro",
                    ContentBlockBodyV1::Heading {
                        level: 2,
                        text: "New intro".into(),
                    },
                ),
            }],
        };
        let changed = patch.materialize(&base, "tenant").unwrap();
        assert_eq!(changed.content.blocks[1], other);
        assert_ne!(changed.content.blocks[0], first);
        assert_eq!(base.blocks[0], first);
        patch.edits.push(CmsContentEditV1::MoveBlock {
            block_key: "intro".into(),
            after: Some("absent".into()),
        });
        assert!(patch.materialize(&base, "tenant").is_err());
    }

    #[test]
    fn commit_receipt_pins_content_base_dispatch_and_exact_input() {
        let request = CmsContentCommitV1 {
            page: CmsContentPageV1 {
                tenant_id: "tenant".into(),
                site_key: "furniture".into(),
                page_key: "contact".into(),
            },
            expected_revision_id: None,
            reason: "Create contact page".into(),
            content: document(Vec::new()),
        };
        assert!(request.validate("tenant").is_ok());
        assert_eq!(
            request.validate("another"),
            Err(CmsContentFailureV1::AdmissionDenied)
        );
        let mut receipt = CmsContentReceiptV1 {
            page: request.page.clone(),
            revision_id: "revision-1".into(),
            number: 1,
            base_revision_id: None,
            principal: "installed-author".into(),
            reason: request.reason.clone(),
            content: request.content.clone(),
            dispatch_key: "a".repeat(64),
            input_sha256: "b".repeat(64),
        };
        assert!(receipt
            .validate_for(&request, &"a".repeat(64), &"b".repeat(64))
            .is_ok());
        receipt.content.title = "Changed".into();
        assert_eq!(
            receipt.validate_for(&request, &"a".repeat(64), &"b".repeat(64)),
            Err(CmsContentFailureV1::ReceiptInvalid)
        );
    }

    #[test]
    fn contact_and_catalog_have_no_required_article_roles() {
        let contact = document(vec![block(
            "contact",
            ContentBlockBodyV1::Text {
                runs: vec![InlineContentV1::Text {
                    text: "Contact us in Warsaw.".into(),
                }],
            },
        )]);
        assert!(contact.validate_structure().is_ok());
        let catalog = document(vec![
            block(
                "catalog",
                ContentBlockBodyV1::Cards {
                    cards: vec![ContentCardV1 {
                        title: "Oak table".into(),
                        description: "Solid oak".into(),
                        target: ContentLinkV1::Page {
                            page_key: "oak-table".into(),
                        },
                        media: None,
                    }],
                },
            ),
            block(
                "request",
                ContentBlockBodyV1::CallToAction {
                    label: "Contact".into(),
                    target: ContentLinkV1::Page {
                        page_key: "contact".into(),
                    },
                },
            ),
        ]);
        assert!(catalog.validate_structure().is_ok());
        assert!(document(Vec::new()).validate_structure().is_ok());
    }

    #[test]
    fn invalid_links_duplicate_keys_and_ragged_tables_are_rejected() {
        let valid = block(
            "title",
            ContentBlockBodyV1::Heading {
                level: 2,
                text: "Documents".into(),
            },
        );
        let duplicate = document(vec![valid.clone(), valid]);
        assert_eq!(
            duplicate.validate_structure().unwrap_err(),
            ContentValidationIssueV1 {
                block_index: Some(1),
                code: Code::DuplicateBlock,
            }
        );
        let link = document(vec![block(
            "unsafe",
            ContentBlockBodyV1::CallToAction {
                label: "Open".into(),
                target: ContentLinkV1::External {
                    url: "javascript:alert(1)".into(),
                },
            },
        )]);
        assert_eq!(
            link.validate_structure().unwrap_err().code,
            Code::InvalidLink
        );
        let table = document(vec![block(
            "table",
            ContentBlockBodyV1::Table {
                columns: vec![ContentTableColumnV1 {
                    label: "Days".into(),
                    unit: None,
                }],
                rows: vec![vec!["5".into(), "6".into()]],
            },
        )]);
        assert_eq!(
            table.validate_structure().unwrap_err().code,
            Code::InvalidTable
        );
    }

    #[test]
    fn exact_chart_data_and_media_require_consistent_structure() {
        let chart = document(vec![block(
            "chart",
            ContentBlockBodyV1::Chart {
                categories: vec!["2025".into(), "2026".into()],
                series: vec![ContentChartSeriesV1 {
                    label: "Value".into(),
                    unit: Some("PLN".into()),
                    decimal_places: 2,
                    values: vec![1250, 1300],
                }],
            },
        )]);
        assert!(chart.validate_structure().is_ok());
        let media = document(vec![block(
            "photo",
            ContentBlockBodyV1::Media {
                media: ContentMediaV1 {
                    storage_key: "assets/photo".into(),
                    content_hash: "a".repeat(64),
                    alt: String::new(),
                    decorative: false,
                    caption: None,
                },
            },
        )]);
        assert_eq!(
            media.validate_structure().unwrap_err().code,
            Code::InvalidMedia
        );
    }

    #[test]
    fn empty_table_cells_cannot_evade_aggregate_item_budget() {
        let table = |key| {
            block(
                key,
                ContentBlockBodyV1::Table {
                    columns: vec![
                        ContentTableColumnV1 {
                            label: "Value".into(),
                            unit: None,
                        };
                        32
                    ],
                    rows: vec![vec![String::new(); 32]; 128],
                },
            )
        };
        let large = document(vec![table("first"), table("second")]);
        assert_eq!(
            large.validate_structure().unwrap_err().code,
            Code::CollectionLimit
        );
    }

    #[test]
    fn aggregate_text_budget_does_not_depend_on_block_count() {
        let large = document(
            (0..9)
                .map(|index| {
                    block(
                        &format!("p{index}"),
                        ContentBlockBodyV1::Text {
                            runs: vec![InlineContentV1::Text {
                                text: "x".repeat(16384),
                            }],
                        },
                    )
                })
                .collect(),
        );
        assert_eq!(
            large.validate_structure().unwrap_err().code,
            Code::TextBudgetExceeded
        );
    }
}
