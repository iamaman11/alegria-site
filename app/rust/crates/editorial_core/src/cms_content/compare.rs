//! Pure comparison of two caller-supplied C03 snapshots. This is a diff,
//! never a lookup, a new verification of a claim or a publishing decision.
use super::*;
use crate::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OperationRef, OwnerPureOperation};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub revision: CmsContentReceiptV1,
    pub history: CmsContentHistoryEntryV1,
    pub origin: Option<batch::BatchOrigin>,
}

/// Only these identifiers cross MCP for a comparison of saved revisions.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavedPair {
    pub tenant_id: String,
    pub site_key: String,
    pub from: batch::RevisionRef,
    pub to: batch::RevisionRef,
}

impl SavedPair {
    pub fn validate(&self, tenant: &str) -> Result<(), CmsContentFailureV1> {
        for reference in [&self.from, &self.to] {
            let page = CmsContentPageV1 {
                tenant_id: self.tenant_id.clone(),
                site_key: self.site_key.clone(),
                page_key: reference.page_key.clone(),
            };
            if !page.valid_for(tenant) {
                return Err(CmsContentFailureV1::AdmissionDenied);
            }
            if !key(&reference.revision_id) {
                return Err(CmsContentFailureV1::InvalidInput);
            }
        }
        Ok(())
    }

    pub fn check(&self, pair: &SnapshotPair, tenant: &str) -> Result<(), CmsContentFailureV1> {
        for (reference, snapshot) in [(&self.from, &pair.from), (&self.to, &pair.to)] {
            let r = &snapshot.revision;
            if self.tenant_id != tenant
                || r.page.tenant_id != tenant
                || self.site_key != r.page.site_key
                || reference.page_key != r.page.page_key
                || reference.revision_id != r.revision_id
            {
                return Err(CmsContentFailureV1::ReceiptInvalid);
            }
        }
        Ok(())
    }
}

impl Snapshot {
    fn check(&self) -> Result<(), CmsContentFailureV1> {
        let r = &self.revision;
        let h = &self.history;
        let request = CmsContentCommitV1 {
            page: r.page.clone(),
            expected_revision_id: r.base_revision_id.clone(),
            reason: r.reason.clone(),
            content: r.content.clone(),
        };
        request.validate(&r.page.tenant_id)?;
        r.validate_for(&request, &h.dispatch_key, &h.input_sha256)?;
        if r.revision_id != h.revision_id
            || r.number != h.number
            || r.principal != h.principal
            || r.base_revision_id != h.base_revision_id
            || r.reason != h.reason
            || r.content.title != h.title
        {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotPair {
    pub from: Snapshot,
    pub to: Snapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceDelta {
    pub block_key: String,
    pub added: Vec<ContentEvidenceV1>,
    pub removed: Vec<ContentEvidenceV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentDiff {
    pub from_revision_id: String,
    pub to_revision_id: String,
    pub same_page: bool,
    pub title_changed: bool,
    pub description_changed: bool,
    pub changes: Vec<CmsContentBlockChangeV1>,
    pub missing_blocks: Vec<String>,
    pub missing_unique_fields: Vec<String>,
    pub added_unique_fields: Vec<String>,
    pub missing_answers: Vec<String>,
    pub evidence: Vec<EvidenceDelta>,
    /// Only known if the target declares the source page as its original.
    pub translation_outdated: Option<bool>,
}

fn difference(from: &[String], to: &[String]) -> Vec<String> {
    from.iter().filter(|v| !to.contains(v)).cloned().collect()
}

fn references(doc: &PageContentV1, key: &str) -> BTreeSet<ContentEvidenceV1> {
    doc.blocks
        .iter()
        .find(|b| b.key == key)
        .into_iter()
        .flat_map(|b| b.evidence.iter().cloned())
        .collect()
}

pub struct CompareSnapshots;
impl Operation for CompareSnapshots {
    type Input = SnapshotPair;
    type Output = ContentDiff;
    type Failure = CmsContentFailureV1;
    fn contract() -> OperationContract {
        let mut op = pure_contract(
            "cms.content.compare",
            "cms.content.snapshot_pair",
            "cms.content.diff",
        );
        op.reference = OperationRef {
            id: "cms.content.compare".into(),
            revision: 2,
        };
        op
    }
}
impl OwnerPureOperation for CompareSnapshots {
    fn evaluate(input: &SnapshotPair) -> Result<ContentDiff, CmsContentFailureV1> {
        let a = &input.from.revision;
        let b = &input.to.revision;
        if a.page.tenant_id != b.page.tenant_id || a.page.site_key != b.page.site_key {
            return Err(CmsContentFailureV1::AdmissionDenied);
        }
        input.from.check()?;
        input.to.check()?;
        if a.revision_id == b.revision_id && a != b {
            return Err(CmsContentFailureV1::ReceiptInvalid);
        }
        let diff = CmsContentComparisonV1::between(
            &CmsContentCompareV1 {
                page: a.page.clone(),
                from_revision_id: a.revision_id.clone(),
                to_revision_id: b.revision_id.clone(),
            },
            &a.content,
            &b.content,
        )?;
        let mut evidence = vec![];
        let mut missing_blocks = vec![];
        for change in &diff.changes {
            let key = &change.block_key;
            if change.to_index.is_none() {
                missing_blocks.push(key.clone())
            }
            let left = references(&a.content, key);
            let right = references(&b.content, key);
            if left != right {
                evidence.push(EvidenceDelta {
                    block_key: key.clone(),
                    added: right.difference(&left).cloned().collect(),
                    removed: left.difference(&right).cloned().collect(),
                })
            }
        }
        let before = input.from.origin.as_ref().map(|o| &o.context);
        let after = input.to.origin.as_ref().map(|o| &o.context);
        let left = before.map_or(&[][..], |c| c.unique_fields.as_slice());
        let right = after.map_or(&[][..], |c| c.unique_fields.as_slice());
        let translation_outdated = after
            .and_then(|c| c.original.as_ref())
            .filter(|o| o.page_key == a.page.page_key)
            .map(|o| o.revision_id != a.revision_id);
        Ok(ContentDiff {
            from_revision_id: a.revision_id.clone(),
            to_revision_id: b.revision_id.clone(),
            same_page: a.page == b.page,
            title_changed: diff.title_changed,
            description_changed: diff.description_changed,
            changes: diff.changes,
            missing_blocks,
            missing_unique_fields: difference(left, right),
            added_unique_fields: difference(right, left),
            missing_answers: difference(
                before.map_or(&[], |c| c.required_answers.as_slice()),
                after.map_or(&[], |c| c.required_answers.as_slice()),
            ),
            evidence,
            translation_outdated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(id: &str) -> Snapshot {
        let r = CmsContentReceiptV1 {
            page: CmsContentPageV1 {
                tenant_id: "t".into(),
                site_key: "s".into(),
                page_key: id.into(),
            },
            revision_id: id.into(),
            number: 1,
            base_revision_id: None,
            principal: "editor".into(),
            reason: "Initial".into(),
            content: PageContentV1 {
                title: "Guide".into(),
                meta_description: None,
                blocks: vec![ContentBlockV1 {
                    key: "intro".into(),
                    body: ContentBlockBodyV1::Text {
                        runs: vec![InlineContentV1::Text {
                            text: "Intro".into(),
                        }],
                    },
                    evidence: vec![],
                }],
            },
            dispatch_key: "d".repeat(64),
            input_sha256: "a".repeat(64),
        };
        Snapshot {
            origin: None,
            history: CmsContentHistoryEntryV1 {
                revision_id: id.into(),
                number: 1,
                base_revision_id: None,
                principal: r.principal.clone(),
                reason: r.reason.clone(),
                title: r.content.title.clone(),
                status: CmsContentStatusV1::Draft,
                created_at_utc_seconds: 1,
                dispatch_key: r.dispatch_key.clone(),
                input_sha256: r.input_sha256.clone(),
            },
            revision: r,
        }
    }

    #[test]
    fn distinguishes_removed_claims_from_added_sources() {
        let mut input = SnapshotPair {
            from: snapshot("first"),
            to: snapshot("second"),
        };
        let claim = ContentEvidenceV1::Knowledge {
            context_key: "site|s".into(),
            claim_key: "claim".into(),
            revision: 1,
            receipt_hash: "c".repeat(64),
        };
        let source = ContentEvidenceV1::Source {
            context_key: "site|s".into(),
            source_key: "source".into(),
            snapshot_ref: "ref".into(),
            section_id: "section".into(),
            section_content_hash: "d".repeat(64),
        };
        input.from.revision.content.blocks[0]
            .evidence
            .push(claim.clone());
        input.to.revision.content.blocks[0]
            .evidence
            .push(source.clone());
        let diff = CompareSnapshots::evaluate(&input).unwrap();
        assert_eq!(diff.evidence[0].removed, [claim]);
        assert_eq!(diff.evidence[0].added, [source]);
        assert!(!diff.changes[0].body_changed);
        assert!(diff.changes[0].evidence_changed);
        assert_eq!(diff.translation_outdated, None);
    }

    #[test]
    fn saved_comparison_requires_exact_ordered_revisions_in_tenant() {
        let pair = SnapshotPair {
            from: snapshot("left"),
            to: snapshot("right"),
        };
        let reference = |key: &str| batch::RevisionRef {
            page_key: key.into(),
            revision_id: key.into(),
        };
        let mut query = SavedPair {
            tenant_id: "t".into(),
            site_key: "s".into(),
            from: reference("left"),
            to: reference("right"),
        };
        query.validate("t").unwrap();
        query.check(&pair, "t").unwrap();
        assert_eq!(
            query.validate("other"),
            Err(CmsContentFailureV1::AdmissionDenied)
        );
        query.to.revision_id = "left".into();
        assert_eq!(
            query.check(&pair, "t"),
            Err(CmsContentFailureV1::ReceiptInvalid)
        );
    }

    #[test]
    fn rejects_foreign_pages_and_mixed_history() {
        let mut input = SnapshotPair {
            from: snapshot("first"),
            to: snapshot("second"),
        };
        input.to.history.revision_id = "wrong".into();
        assert_eq!(
            CompareSnapshots::evaluate(&input),
            Err(CmsContentFailureV1::ReceiptInvalid)
        );
        input.to.revision.page.site_key = "another".into();
        assert_eq!(
            CompareSnapshots::evaluate(&input),
            Err(CmsContentFailureV1::AdmissionDenied)
        );
    }
}
