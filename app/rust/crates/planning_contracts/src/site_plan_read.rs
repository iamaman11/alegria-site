//! Independent read of the exact current planning snapshot, not CMS state.
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    verified_support_contract::contract,
};

use crate::{PlanningScopeV1, SiteSnapshotV1};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SitePlanReadV1 {
    pub tenant_id: String,
    /// Business selector; scope hashes are derived by the existing model.
    pub scope: PlanningScopeV1,
}

impl SitePlanReadV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if self.tenant_id != tenant
            || self.tenant_id.is_empty()
            || self.tenant_id.len() > 128
            || self.tenant_id.trim() != self.tenant_id
            || self.tenant_id.chars().any(char::is_control)
        {
            return Err(Failure::AdmissionDenied);
        }
        self.scope.normalized().map_err(|_| Failure::InvalidInput)?;
        Ok(())
    }

    pub fn validate_snapshot(&self, snapshot: &SiteSnapshotV1) -> Result<(), Failure> {
        let expected = self.scope.signature().map_err(|_| Failure::InvalidInput)?;
        let actual = snapshot
            .scope
            .signature()
            .map_err(|_| Failure::ReceiptInvalid)?;
        if actual != expected {
            return Err(Failure::ReceiptInvalid);
        }
        crate::reconcile::validate_current_snapshot(snapshot, &expected)
            .map_err(|_| Failure::ReceiptInvalid)
    }
}

pub struct ReadSitePlan;

impl Operation for ReadSitePlan {
    type Input = SitePlanReadV1;
    type Output = SiteSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "planning.site_plan.read",
            "postgres_store",
            &[("input", "planning.site_plan.read_request")],
            ("output", "planning.site_snapshot"),
            Some("postgres.site_plan.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        reconcile::ReconcileSite, IaBuildOutputV1, LinkPlanOutputV1, TopicPlanningScopeV1,
    };

    #[test]
    fn exact_read_snapshot_is_the_existing_reconcile_input() {
        let request = SitePlanReadV1 {
            tenant_id: "tenant".into(),
            scope: PlanningScopeV1::Topic(TopicPlanningScopeV1 {
                market: "global".into(),
                locale: "en".into(),
                site_key: "catalog".into(),
                topic_key: "products".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            }),
        };
        request.validate("tenant").unwrap();
        assert_eq!(request.validate("foreign"), Err(Failure::AdmissionDenied));
        let mut snapshot = SiteSnapshotV1 {
            scope: request.scope.clone(),
            tree: IaBuildOutputV1 {
                keyword_clusters: Vec::new(),
                page_nodes: Vec::new(),
                page_blueprints: Vec::new(),
                cannibalization_conflicts: Vec::new(),
            },
            links: LinkPlanOutputV1 { links: Vec::new() },
            published_page_keys: Vec::new(),
        };
        request.validate_snapshot(&snapshot).unwrap();
        assert_eq!(
            ReadSitePlan::contract().outputs[&"output".into()],
            ReconcileSite::contract().inputs[&"current".into()]
        );
        snapshot.published_page_keys.push("not-present".into());
        assert_eq!(
            request.validate_snapshot(&snapshot),
            Err(Failure::ReceiptInvalid)
        );
        snapshot.published_page_keys.clear();
        let PlanningScopeV1::Topic(topic) = &mut snapshot.scope else {
            unreachable!();
        };
        topic.topic_key = "another".into();
        assert_eq!(
            request.validate_snapshot(&snapshot),
            Err(Failure::ReceiptInvalid)
        );
    }
}
