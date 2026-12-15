//! One wire format for PostgreSQL owner exports. The owner selects admission
//! explicitly. A routed contract alone cannot enable direct execution.
use anyhow::{ensure, Result};
use operation_protocol::{
    OperationContract, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use postgres_store::truth_review_effect_v3::PG_OWNER_TASK_QUEUE_V1;
use serde::Serialize;
use trusted_owner_catalog::NativeEffectAdmissionV1;

pub(super) fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "PostgreSQL owner requires immutable build SHA"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

#[derive(Serialize)]
struct ParameterSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
}

#[derive(Serialize)]
struct CatalogEntry {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    parameter_schema: ParameterSchema,
    owner_schema: PinnedOwnerOperationSchemaV3,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_effect_admission: Option<NativeEffectAdmissionV1>,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

pub(super) fn export(
    build: &str,
    admission: Option<NativeEffectAdmissionV1>,
    operations: impl IntoIterator<Item = (OperationContract, Result<PinnedOwnerOperationSchemaV3>)>,
) -> Result<String> {
    let mut entries = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (contract, schema) in operations {
        ensure!(
            seen.insert(contract.reference.clone()),
            "duplicate PG operation"
        );
        let owner_schema = schema?;
        owner_schema.validate(&contract)?;
        entries.push(CatalogEntry {
            route: route(&contract, build)?,
            contract,
            parameter_schema: ParameterSchema {
                kind: "object",
                additional_properties: false,
            },
            owner_schema,
            native_effect_admission: admission,
        });
    }
    ensure!(!entries.is_empty(), "empty PG export");
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::Operation;
    use planning_contracts::CommitSitePlan;

    #[test]
    fn rejects_invalid_build_duplicates_empty_and_wrong_schema() {
        let build = "a".repeat(40);
        let contract = CommitSitePlan::contract();
        let doc = crate::site_plan_owner::catalog_document(&build).unwrap();
        let value: serde_json::Value = serde_json::from_str(&doc).unwrap();
        let schema: PinnedOwnerOperationSchemaV3 =
            serde_json::from_value(value["entries"][0]["owner_schema"].clone()).unwrap();
        assert!(export(&build, None, []).is_err());
        assert!(route(&contract, &"0".repeat(40)).is_err());
        assert!(export(
            &build,
            None,
            [
                (contract.clone(), Ok(schema.clone())),
                (contract.clone(), Ok(schema.clone())),
            ]
        )
        .is_err());
        let mut wrong = contract;
        wrong.reference.revision += 1;
        assert!(export(&build, None, [(wrong, Ok(schema))]).is_err());
    }
}
