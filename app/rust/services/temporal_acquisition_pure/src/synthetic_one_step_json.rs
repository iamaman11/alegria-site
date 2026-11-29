//! Explicitly opted-in, provider-free one-step smoke for the isolated pilot.
//! Uses the *same* V2 parent and Acquisition Child as normal execution, but
//! only an immutable `.example.test` input. No SQL, source fetch or effects.

use std::collections::{BTreeMap, BTreeSet};

use acquisition::operations::{ClassifySourcePage, ClassifySourcePageInput};
use acquisition::source_relevance::PageUtilityClassifierOutput;
use anyhow::{ensure, Context, Result};
use operation_protocol::{
    AdmittedArtifactV1, ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact,
    Operation, OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1,
    PlanHash, RunScope, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
    PLAN_SCHEMA_REVISION,
};
use uuid::Uuid;

pub(super) const PILOT_TENANT: &str = "site-architect-pilot";

pub(super) fn synthetic_run(request_id: Uuid, build_id: &str) -> Result<OperationDagRunV6> {
    ensure!(!request_id.is_nil(), "synthetic request ID must not be nil");
    let route_catalog: TrustedRouteCatalog = super::trusted_owner_catalog(build_id)?;
    let installed = ClassifySourcePage::contract();
    let mut contracts = ContractCatalog::default();
    contracts.register_contract(installed.clone())?;
    let scope = RunScope {
        tenant_id: PILOT_TENANT.into(),
        run_id: request_id.to_string(),
    };
    let (input_port, input_schema) = installed
        .inputs
        .iter()
        .next()
        .context("ClassifySourcePage input port missing")?;
    let (output_port, _) = installed
        .outputs
        .iter()
        .next()
        .context("ClassifySourcePage output port missing")?;
    ensure!(installed.inputs.len() == 1 && installed.outputs.len() == 1);
    let payload = serde_json::to_vec(&ClassifySourcePageInput {
        url: "https://example.test/directory".into(),
        title: "Public test directory".into(),
        raw_text: "All countries".into(),
    })?;
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: BTreeMap::from([(
            "source".into(),
            ExternalArtifact {
                schema: input_schema.clone(),
                scope: scope.clone(),
                provenance: "synthetic-example-test-only-v1".into(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: installed.reference.clone(),
            inputs: BTreeMap::from([(
                input_port.clone(),
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([(output_port.clone(), "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(&contracts)?;
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "source".into(),
            AdmittedArtifactV1 {
                schema: input_schema.clone(),
                scope,
                provenance: "synthetic-example-test-only-v1".into(),
                payload,
            },
        )]),
        owner_commands: BTreeMap::from([(
            "one_step".into(),
            OwnerCommandWireV1 {
                operation: installed.reference.clone(),
                owner: installed.owner.clone(),
                contract_hash: installed.fingerprint()?,
                command_bytes: b"{}".to_vec(),
            },
        )]),
        pinned_routes: route_catalog.trusted_snapshot_for([&installed.reference])?,
        plan,
    };
    run.plan.validate(route_catalog.catalog())?;
    route_catalog.validate_run_routes(&run)?;
    Ok(run)
}

pub(super) fn checked_output(
    receipt: &OperationDagReceiptV1,
) -> Result<PageUtilityClassifierOutput> {
    ensure!(receipt.order == vec!["one_step".into()] && receipt.owner_results.len() == 1);
    let output = &receipt
        .artifacts
        .get(&"result".into())
        .context("synthetic Acquisition result absent")?
        .payload;
    let classified: PageUtilityClassifierOutput = serde_json::from_slice(output)?;
    Ok(classified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_one_step_is_exactly_one_pure_classification() {
        let id = Uuid::new_v4();
        let run = synthetic_run(id, &"a".repeat(40)).unwrap();
        assert_eq!(run.plan.scope.tenant_id, PILOT_TENANT);
        assert_eq!(run.plan.nodes.len(), 1);
        assert!(run.plan.allowed_effects.is_empty());
        assert!(run.plan.nodes[0].permitted_effects.is_empty());
        assert_eq!(run.pinned_routes.len(), 1);
        assert_eq!(
            run.pinned_routes[0].operation.id.as_str(),
            "acquisition.classify_source_page"
        );
        assert_eq!(run.pinned_routes[0].operation.revision, 1);
        assert!(
            String::from_utf8_lossy(&run.admitted[&"source".into()].payload)
                .contains("example.test")
        );
        assert!(synthetic_run(Uuid::nil(), &"a".repeat(40)).is_err());
        assert!(synthetic_run(id, "untrusted-build").is_err());
    }
}
