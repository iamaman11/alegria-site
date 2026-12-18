//! Transport for a large plan. Only the assembled PlanChange can produce a revision.
use crate::site_architecture::{Assignment, Experiment, PlanPage, PlanRevision};
use crate::site_project::{label, site_key, tenant_key};
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    verified_support_contract::contract,
};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanUpload {
    pub tenant_id: String,
    pub site_key: String,
    pub expected_revision: u64,
    pub upload_id: String,
    pub part_count: u16,
    pub action: UploadAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UploadAction {
    /// Zero-based index. Cross-part links and assignments are checked at commit.
    Part {
        index: u16,
        pages: Vec<PlanPage>,
        assignments: Vec<Assignment>,
    },
    /// Exact checksums of the accepted parts, in index order.
    Commit {
        checksums: Vec<String>,
        reason: String,
        exceptions: Vec<String>,
        experiment: Option<Experiment>,
    },
}

pub fn checksum(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl PlanUpload {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) || !site_key(&self.site_key) {
            return Err(Failure::AdmissionDenied);
        }
        let valid = match &self.action {
            UploadAction::Part {
                index,
                pages,
                assignments,
            } => {
                *index < self.part_count
                    && !(pages.is_empty() && assignments.is_empty())
                    && pages.len() <= 1000
                    && assignments.len() <= 2000
            }
            UploadAction::Commit {
                checksums,
                reason,
                exceptions,
                ..
            } => {
                checksums.len() == usize::from(self.part_count)
                    && checksums.iter().all(|hash| checksum(hash))
                    && label(reason, 2048)
                    && exceptions.len() <= 128
            }
        };
        if !valid
            || !site_key(&self.upload_id)
            || self.expected_revision >= i64::MAX as u64
            || !(1..=64).contains(&self.part_count)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum UploadReceipt {
    Staged {
        upload_id: String,
        index: u16,
        checksum: String,
    },
    Committed {
        revision: PlanRevision,
    },
}

pub struct UploadSitePlan;
impl Operation for UploadSitePlan {
    type Input = PlanUpload;
    type Output = UploadReceipt;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "planning.site_plan.upload",
            "postgres_store",
            &[("input", "planning.plan_upload")],
            ("output", "planning.upload_receipt"),
            Some("postgres.site_plan.commit_v2"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_requires_one_lowercase_digest_per_part_in_the_same_tenant() {
        let mut upload = PlanUpload {
            tenant_id: "editor".into(),
            site_key: "guides".into(),
            expected_revision: 0,
            upload_id: "batch-1".into(),
            part_count: 2,
            action: UploadAction::Commit {
                checksums: vec!["a".repeat(64), "b".repeat(64)],
                reason: "New site".into(),
                exceptions: vec![],
                experiment: None,
            },
        };
        upload.validate("editor").unwrap();
        assert_eq!(upload.validate("other"), Err(Failure::AdmissionDenied));
        upload.part_count = 1;
        assert_eq!(upload.validate("editor"), Err(Failure::InvalidInput));
        upload.part_count = 2;
        if let UploadAction::Commit { checksums, .. } = &mut upload.action {
            checksums[0] = "A".repeat(64);
        }
        assert_eq!(upload.validate("editor"), Err(Failure::InvalidInput));
    }

    #[test]
    fn part_cannot_be_empty_or_outside_the_manifest() {
        let mut upload = PlanUpload {
            tenant_id: "editor".into(),
            site_key: "guides".into(),
            expected_revision: 4,
            upload_id: "batch-2".into(),
            part_count: 1,
            action: UploadAction::Part {
                index: 0,
                pages: vec![],
                assignments: vec![],
            },
        };
        assert_eq!(upload.validate("editor"), Err(Failure::InvalidInput));
        if let UploadAction::Part {
            index, assignments, ..
        } = &mut upload.action
        {
            *index = 1;
            assignments.push(Assignment {
                group: "group".into(),
                market: "GB".into(),
                locale: "en".into(),
                queries: vec!["repair".into()],
                visitor_task: "Repair".into(),
                page: Some("in-another-part".into()),
                reason: "Guide".into(),
                observations: vec![],
                alternatives: vec![],
            });
        }
        assert_eq!(upload.validate("editor"), Err(Failure::InvalidInput));
        upload.part_count = 2;
        upload.validate("editor").unwrap();
        upload.part_count = 65;
        assert_eq!(upload.validate("editor"), Err(Failure::InvalidInput));
    }
}
