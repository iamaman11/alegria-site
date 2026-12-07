//! The independent planning algorithm is shared with the PostgreSQL owner.
pub use planning_contracts::reconcile::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_pure_operations::{BuildInformationArchitecture, IaBuildInputV1};
    use operation_protocol::{IdempotencyPolicy, Operation, OwnerPureOperation};
    use planning_contracts::{IaBuildOutputV1, LinkPlanOutputV1, PlanningScopeV1};

    fn input() -> SiteReconcileInputV1 {
        let scope = PlanningScopeV1::Visa(planning_contracts::VisaPlanningScopeV1 {
            market: "alegria-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
            raw_scope_tuple: None,
            scope_signature: None,
        });
        let tree = BuildInformationArchitecture::evaluate(&IaBuildInputV1 {
            scope: scope.clone(),
            keyword_clusters: Vec::new(),
        })
        .unwrap();
        let links = LinkPlanOutputV1 { links: Vec::new() };
        SiteReconcileInputV1 {
            tree,
            links: links.clone(),
            current: SiteSnapshotV1 {
                scope,
                tree: IaBuildOutputV1 {
                    keyword_clusters: Vec::new(),
                    page_nodes: Vec::new(),
                    page_blueprints: Vec::new(),
                    cannibalization_conflicts: Vec::new(),
                },
                links,
                published_page_keys: Vec::new(),
            },
        }
    }

    #[test]
    fn exact_three_ports_and_independent_structural_result() {
        let contract = ReconcileSite::contract();
        assert_eq!(contract.inputs.len(), 3);
        assert!(contract.effects.is_empty());
        let input = input();
        let result = ReconcileSite::evaluate(&input).unwrap();
        assert_eq!(result.tree.page_nodes.len(), input.tree.page_nodes.len());
        assert!(result.retired_page_keys.is_empty());
        assert!(result.links.links.iter().all(|link| link.required));
    }

    #[test]
    fn duplicate_paths_foreign_scope_and_forged_publication_are_denied() {
        let mut value = input();
        value.tree.page_nodes[0].scope_signature = "foreign".into();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidTree
        );
        let mut value = input();
        value.tree.page_nodes.push(value.tree.page_nodes[0].clone());
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidTree
        );
        let mut value = input();
        value.tree.page_nodes[0].lifecycle_state = "published".into();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }

    #[test]
    fn duplicate_public_identity_and_blueprint_change_are_denied() {
        let mut value = input();
        value.current.tree = value.tree.clone();
        let key = value.tree.page_nodes[0].page_node_key.clone();
        value.current.published_page_keys = vec![key.clone(), key];
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::InvalidSnapshot
        );
        value.current.published_page_keys.pop();
        let blueprint_key = value.tree.page_nodes[0].blueprint_key.clone();
        value
            .tree
            .page_blueprints
            .iter_mut()
            .find(|blueprint| blueprint.blueprint_key == blueprint_key)
            .unwrap()
            .title_pattern
            .push_str(" changed");
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }

    #[test]
    fn plan_commit_contract_recomputes_changes_and_pins_actual_snapshot() {
        let input = input();
        let changes = ReconcileSite::evaluate(&input).unwrap();
        let contract = CommitSitePlan::contract();
        assert_eq!(
            contract.inputs[&"changes".into()],
            ReconcileSite::contract().outputs[&"changes".into()]
        );
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        let prepared = prepare_site_plan_write(&changes, &input.current).unwrap();
        assert_eq!(prepared.ia.page_nodes.len(), 2);
        assert!(prepared.ia.page_nodes[0].parent_page_node_key.is_empty());
        assert_eq!(
            prepared.ia.page_nodes[1].parent_page_node_key,
            prepared.ia.page_nodes[0].page_node_key
        );
        let mut forged = changes.clone();
        forged.tree.page_nodes[0].canonical_slug = "forged".into();
        assert!(matches!(
            prepare_site_plan_write(&forged, &input.current),
            Err(SitePlanCommitFailureV1::InvalidChanges)
        ));
        let mut actual = input.current.clone();
        actual.tree = input.tree.clone();
        assert!(matches!(
            prepare_site_plan_write(&changes, &actual),
            Err(SitePlanCommitFailureV1::StaleSnapshot)
        ));
    }

    #[test]
    fn a_published_identity_cannot_disappear() {
        let mut value = input();
        value.current.tree = value.tree.clone();
        value
            .current
            .published_page_keys
            .push(value.tree.page_nodes[0].page_node_key.clone());
        value.tree.page_nodes.clear();
        assert_eq!(
            ReconcileSite::evaluate(&value).unwrap_err(),
            SiteReconcileFailureV1::PublishedIdentityChanged
        );
    }
}
