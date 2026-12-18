//! A batch is resumable by (site, batch, page). A review concerns exactly
//! one immutable revision, including when a page has a public predecessor.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RevisionRef {
    pub page_key: String,
    pub revision_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialContext {
    pub locale: String,
    pub original: Option<RevisionRef>,
    pub manual: bool,
    pub brief: String,
    pub required_answers: Vec<String>,
    pub constraints: Vec<String>,
    pub unique_fields: Vec<String>,
    pub template_exceptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchItem {
    pub change: CmsContentWriteV1,
    pub context: EditorialContext,
}

impl BatchItem {
    pub fn page(&self) -> &CmsContentPageV1 {
        match &self.change {
            CmsContentWriteV1::Full(c) => &c.page,
            CmsContentWriteV1::Patch(c) => &c.page,
        }
    }

    pub fn base(&self) -> Option<&str> {
        match &self.change {
            CmsContentWriteV1::Full(c) => c.expected_revision_id.as_deref(),
            CmsContentWriteV1::Patch(c) => Some(&c.expected_revision_id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentBatch {
    pub tenant_id: String,
    pub site_key: String,
    pub batch_id: String,
    #[schemars(length(min = 1, max = 25))]
    pub items: Vec<BatchItem>,
}

fn valid_notes(notes: &[String]) -> bool {
    notes.len() <= 16 && notes.iter().all(|n| valid_reason(n) && n.len() <= 512)
}

impl ContentBatch {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        if self.tenant_id != tenant {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        if !key(&self.batch_id) || !(1..=25).contains(&self.items.len()) {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        let mut pages = BTreeSet::new();
        for item in &self.items {
            item.change.validate(tenant)?;
            let p = item.page();
            if p.site_key != self.site_key {
                return Err(CmsContentFailureV1::AdmissionDenied);
            }
            let c = &item.context;
            if !pages.insert(&p.page_key)
                || !key(&c.locale)
                || !valid_reason(&c.brief)
                || [
                    &c.required_answers,
                    &c.constraints,
                    &c.unique_fields,
                    &c.template_exceptions,
                ]
                .iter()
                .any(|a| !valid_notes(a))
                || c.original.as_ref().is_some_and(|o| {
                    o.page_key == p.page_key || !key(&o.page_key) || !key(&o.revision_id)
                })
            {
                return Err(CmsContentFailureV1::InvalidInput);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchOrigin {
    pub batch_id: String,
    pub context: EditorialContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Saved,
    Excluded,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ItemReceipt {
    pub page_key: String,
    pub outcome: Outcome,
    /// New revision on success, observed working version otherwise.
    pub revision_id: Option<String>,
    pub reason: String,
    pub item_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchReceipt {
    pub tenant_id: String,
    pub site_key: String,
    pub batch_id: String,
    pub items: Vec<ItemReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestReview {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    pub reason: String,
    pub assessment_refs: Vec<String>,
    pub comments: Vec<String>,
}

impl RequestReview {
    pub fn review(&self) -> CmsContentReviewV1 {
        CmsContentReviewV1 {
            page: self.page.clone(),
            revision_id: self.revision_id.clone(),
            expected_review_number: 0,
            action: CmsContentReviewActionV1::Request,
            reason: self.reason.clone(),
        }
    }
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        self.review().validate(tenant)?;
        if self.assessment_refs.len() > 16
            || self.assessment_refs.iter().any(|r| !key(r))
            || !valid_notes(&self.comments)
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewDecision {
    pub page: CmsContentPageV1,
    pub revision_id: String,
    pub expected_review_number: u64,
    pub previous_event: String,
    pub action: CmsContentReviewActionV1,
    pub reason: String,
}

impl ReviewDecision {
    pub fn review(&self) -> CmsContentReviewV1 {
        CmsContentReviewV1 {
            page: self.page.clone(),
            revision_id: self.revision_id.clone(),
            expected_review_number: self.expected_review_number,
            action: self.action,
            reason: self.reason.clone(),
        }
    }
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        self.review().validate(tenant)?;
        if self.expected_review_number == 0
            || !digest(&self.previous_event)
            || self.action == CmsContentReviewActionV1::Request
        {
            return Err(CmsContentFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewContext {
    pub authorized_role: String,
    pub assessment_refs: Vec<String>,
    pub comments: Vec<String>,
    pub previous_event: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialReceipt {
    pub receipt: CmsContentReviewReceiptV1,
    pub context: ReviewContext,
}

/// Keep V1 page and cursor validation unchanged. Keys are immutable revision
/// IDs and review dispatch keys respectively. Legacy entries have no metadata.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentHistory {
    pub history: CmsContentHistoryPageV1,
    pub origins: std::collections::BTreeMap<String, BatchOrigin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewHistory {
    pub history: CmsContentReviewHistoryPageV1,
    pub contexts: std::collections::BTreeMap<String, ReviewContext>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page() -> CmsContentPageV1 {
        CmsContentPageV1 {
            tenant_id: "t".into(),
            site_key: "s".into(),
            page_key: "home".into(),
        }
    }
    #[test]
    fn request_and_decision_are_disjoint() {
        let mut r = ReviewDecision {
            page: page(),
            revision_id: "rev".into(),
            expected_review_number: 1,
            previous_event: "a".repeat(64),
            action: CmsContentReviewActionV1::Approve,
            reason: "Checked".into(),
        };
        r.validate("t").unwrap();
        assert_eq!(
            r.validate("other"),
            Err(CmsContentFailureV1::AdmissionDenied)
        );
        r.action = CmsContentReviewActionV1::Request;
        assert!(r.validate("t").is_err());
        r.action = CmsContentReviewActionV1::Block;
        r.previous_event = "not an event".into();
        assert!(r.validate("t").is_err());
    }
    #[test]
    fn batch_is_site_scoped_and_unambiguous() {
        let item = BatchItem {
            change: CmsContentWriteV1::Patch(CmsContentPatchV1 {
                page: page(),
                expected_revision_id: "old".into(),
                reason: "Clarify".into(),
                edits: vec![CmsContentEditV1::SetTitle {
                    title: "Home".into(),
                }],
            }),
            context: EditorialContext {
                locale: "en".into(),
                original: None,
                manual: false,
                brief: "Explain".into(),
                required_answers: vec![],
                constraints: vec![],
                unique_fields: vec![],
                template_exceptions: vec![],
            },
        };
        let mut b = ContentBatch {
            tenant_id: "t".into(),
            site_key: "s".into(),
            batch_id: "b".into(),
            items: vec![item.clone()],
        };
        b.validate("t").unwrap();
        b.items.push(item);
        assert!(b.validate("t").is_err());
        b.items.pop();
        b.site_key = "other".into();
        assert_eq!(b.validate("t"), Err(CmsContentFailureV1::AdmissionDenied));
    }
}
